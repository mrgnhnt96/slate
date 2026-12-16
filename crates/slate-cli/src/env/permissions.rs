//! Setting an environment's permissions up before the first test
//! (`docs/environments.md#reaching-a-state`): read what the app has, work
//! out the cheapest way to each wanted state, take it, read again and write
//! the record.
//!
//! The cheapest way is nothing when the state is already right, then the
//! OS's own tool (`pm`, `simctl privacy`, `tccutil`) to go back to
//! `not-asked` (or, on Android, on to `denied`), then the app's own request
//! with Slate answering the OS's prompt. What only a reinstall reaches is
//! [`Route::Reinstall`], not applied until Slate reinstalls.
//!
//! Before any of it, a permission the environment wants that the app
//! doesn't declare stops setup, naming the key to add
//! (`docs/environments.md#which-key-the-app-declares`). Slate never writes
//! the app's `Info.plist`, manifest or bundle.

use std::collections::BTreeMap;
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use slate::look::Key;
use slate::wire::{ENV_PORT, ENV_TOKEN};

use super::{Applied, Environment, NotApplied, Permission, Record, Reinstall, State};
use crate::client::{Client, Failure};
use crate::connect::{Connection, Link, Tools};
use crate::report::Exit;
use crate::touch::{Touch, tap_os_any};

/// What the record says of a state the Mac doesn't read back.
const NOT_READ: &str = "not read";
/// How long the app's request waits for its prompt to be answered.
const REQUEST_TIMEOUT: u64 = 20_000;
/// How long Slate waits for the prompt to show.
const PROMPT_TIMEOUT: u64 = 15_000;
/// The button of the intro iOS 18 shows before an app's first photos
/// prompt ("Privacy for Your Photos"), with the prompt behind it.
pub const PHOTOS_INTRO: &str = "Continue";
/// How long the app has to serve again after setup relaunches it.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

/// A permission's state as setup reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Is {
    /// One an environment can want.
    State(State),
    /// One no environment wants: `denied-once`, `not-granted`,
    /// `restricted`, `fixed`, `unavailable`, `not read`.
    Other(String),
}

impl Is {
    pub fn named(name: &str) -> Self {
        State::parse(name).map_or_else(|_| Is::Other(name.to_owned()), Is::State)
    }

    pub fn name(&self) -> &str {
        match self {
            Is::State(state) => state.name(),
            Is::Other(name) => name,
        }
    }
}

/// The device setup works on, as far as reaching a state goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Android {
        serial: Option<String>,
        package: String,
        api: u32,
    },
    Simulator {
        device: String,
        bundle: String,
    },
    /// A real iPhone: no OS tool to reset a permission. `device_port` is
    /// the port the app serves on in the phone, which a launch gives it:
    /// `None` on a connection saved before Slate kept it.
    Iphone {
        udid: String,
        bundle: String,
        device_port: Option<u16>,
    },
    Mac {
        bundle: String,
    },
}

impl Target {
    /// The connection's device, asking an Android device its API level.
    pub fn of(link: &Link, app: &str, tools: &mut dyn Tools) -> Result<Self, Exit> {
        Ok(match link {
            Link::Android { serial, package, .. } => {
                let said = tools
                    .run("adb", &adb(serial, &["shell", "getprop", "ro.build.version.sdk"]), &[])
                    .map_err(Exit::connect)?;
                let api = said
                    .trim()
                    .parse()
                    .map_err(|_| Exit::connect(format!("the device gave API level {:?}, not a number", said.trim())))?;
                Target::Android { serial: serial.clone(), package: package.clone(), api }
            }
            Link::Simulator { device, bundle, .. } => {
                Target::Simulator { device: device.clone(), bundle: bundle.clone() }
            }
            Link::Ios { udid, bundle, device_port, .. } => {
                Target::Iphone { udid: udid.clone(), bundle: bundle.clone(), device_port: *device_port }
            }
            Link::Mac { .. } => Target::Mac { bundle: app.to_owned() },
        })
    }
}

/// An Android runtime permission's line in `dumpsys package`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub granted: bool,
    pub flags: Vec<String>,
}

/// What setup read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Read {
    pub states: BTreeMap<Permission, Is>,
    /// Android: each permission `dumpsys package` lists, by its name.
    pub grants: BTreeMap<String, Grant>,
}

impl Read {
    fn is(&self, permission: Permission) -> Is {
        self.states.get(&permission).cloned().unwrap_or_else(|| Is::Other(NOT_READ.into()))
    }
}

/// `GET /permissions`'s states, by permission; names Slate doesn't know
/// are left out.
pub fn app_states(answer: &Value) -> Result<BTreeMap<Permission, String>, String> {
    let all = answer["permissions"].as_object().ok_or("GET /permissions gave no \"permissions\" object")?;
    let mut states = BTreeMap::new();
    for (name, entry) in all {
        let Ok(permission) = Permission::parse(name) else { continue };
        let state = entry["state"].as_str().ok_or_else(|| format!("GET /permissions gave {name} no state"))?;
        states.insert(permission, state.to_owned());
    }
    Ok(states)
}

/// A permission the environment wants that the app doesn't declare, and
/// what the app looked for: the `Info.plist` usage key or the manifest
/// permission for the device's OS version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Undeclared {
    pub permission: Permission,
    pub key: String,
}

/// Each permission in `wanted` that `GET /permissions` says the app doesn't
/// declare. An entry with no `declared` (a `slate_flutter` from before it
/// said) is taken as declared: the app refuses the request itself.
pub fn undeclared(answer: &Value, wanted: &BTreeMap<Permission, State>) -> Vec<Undeclared> {
    wanted
        .keys()
        .filter_map(|permission| {
            let entry = &answer["permissions"][permission.name()];
            let key = entry["key"].as_str()?;
            (entry["declared"] == json!(false)).then(|| Undeclared { permission: *permission, key: key.to_owned() })
        })
        .collect()
}

/// Why setup stops when the app doesn't declare what `env` wants on
/// `target`: one line for each permission, naming what the developer adds.
/// Slate never adds it.
pub fn undeclared_message(env: &str, target: &Target, undeclared: &[Undeclared]) -> String {
    undeclared
        .iter()
        .map(|Undeclared { permission, key }| {
            let add = match target {
                Target::Android { .. } => {
                    format!("<uses-permission android:name=\"{key}\" /> to AndroidManifest.xml")
                }
                _ => format!("{key} to ios/Runner/Info.plist"),
            };
            format!("env {env}: the app doesn't declare {permission}; add {add}")
        })
        .collect::<Vec<_>>()
        .join("\nslate: ")
}

/// The permissions in `adb shell dumpsys package <package>`, from lines such
/// as `android.permission.CAMERA: granted=false, flags=[ USER_SET|USER_FIXED ]`.
/// The first of a name counts: user 0's.
pub fn dumpsys_grants(text: &str) -> BTreeMap<String, Grant> {
    let mut grants = BTreeMap::new();
    for line in text.lines() {
        let Some((name, rest)) = line.trim().split_once(": granted=") else { continue };
        let flags = rest
            .split_once("flags=[")
            .and_then(|(_, flags)| flags.split_once(']'))
            .map(|(flags, _)| {
                flags.split('|').map(str::trim).filter(|flag| !flag.is_empty()).map(str::to_owned).collect()
            })
            .unwrap_or_default();
        grants.entry(name.to_owned()).or_insert(Grant { granted: rest.starts_with("true"), flags });
    }
    grants
}

/// An Android permission's state from its `dumpsys` line.
pub fn android_is(grant: &Grant) -> Is {
    let has = |flag: &str| grant.flags.iter().any(|set| set == flag);
    if grant.granted {
        Is::State(State::Granted)
    } else if has("POLICY_FIXED") || has("SYSTEM_FIXED") {
        Is::Other("fixed".into())
    } else if has("USER_FIXED") {
        Is::State(State::Denied)
    } else if has("USER_SET") {
        Is::Other("denied-once".into())
    } else {
        Is::State(State::NotAsked)
    }
}

/// The Android permission for `permission` at API level `api`, or none
/// below the level it starts at.
pub fn android_name(permission: Permission, api: u32) -> Option<&'static str> {
    Some(match permission {
        Permission::Camera => "android.permission.CAMERA",
        Permission::Microphone => "android.permission.RECORD_AUDIO",
        Permission::Photos if api >= 33 => "android.permission.READ_MEDIA_IMAGES",
        Permission::Photos => "android.permission.READ_EXTERNAL_STORAGE",
        Permission::Location => "android.permission.ACCESS_FINE_LOCATION",
        Permission::Notifications if api >= 33 => "android.permission.POST_NOTIFICATIONS",
        Permission::Contacts => "android.permission.READ_CONTACTS",
        Permission::Calendar => "android.permission.READ_CALENDAR",
        Permission::Bluetooth if api >= 31 => "android.permission.BLUETOOTH_CONNECT",
        Permission::Notifications | Permission::Bluetooth => return None,
    })
}

/// Location's coarse half, which the app asks for beside the fine one.
const COARSE: &str = "android.permission.ACCESS_COARSE_LOCATION";

/// The first API level whose `pm` sets and clears a permission's flags.
/// Below it `pm grant` and `pm revoke` leave the user's flags as they are,
/// so the user's answer can't be undone without a reinstall, and `denied`
/// is reached through the prompt.
pub const PM_FLAGS_FROM: u32 = 30;

/// `simctl privacy`'s service for `permission`, when it has one. Its help
/// doesn't list `camera`, but it resets it.
pub fn simctl_service(permission: Permission) -> Option<&'static str> {
    match permission {
        Permission::Camera => Some("camera"),
        Permission::Photos => Some("photos"),
        Permission::Location => Some("location"),
        Permission::Contacts => Some("contacts"),
        Permission::Calendar => Some("calendar"),
        Permission::Microphone => Some("microphone"),
        Permission::Notifications | Permission::Bluetooth => None,
    }
}

/// How setup reaches a permission's wanted state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// It's in it already.
    Already,
    /// Back to `not-asked` with the OS's tool first when `reset`, then `then`.
    Move { reset: bool, then: Then },
    /// Only a reinstall reaches it, for this reason.
    Reinstall(String),
    /// Nothing Slate does reaches it, for this reason.
    NotApplied(String),
}

/// What setup does once a permission is `not-asked`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    Nothing,
    /// Android: set the user's flags, as a refusal for good does.
    SetDenied,
    /// Android below [`PM_FLAGS_FROM`]: `pm grant`, for a permission the
    /// user refused for good, which the app can't ask again.
    Grant,
    /// The app asks, and Slate answers the prompt.
    Ask(Answer),
}

/// How Slate answers the prompt the app's request shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Deny,
    /// Android below [`PM_FLAGS_FROM`]: "Deny & don't ask again", which the
    /// prompt shows once the user has denied.
    DenyForGood,
    /// Android below [`PM_FLAGS_FROM`]: deny, then ask again and deny for
    /// good.
    DenyTwice,
    /// iOS photos: the limit choice, then close the picker.
    Limit,
    /// iOS notifications asked provisionally: no prompt shows.
    Provisional,
}

/// Each permission `wanted` names, and how setup reaches it on `target`
/// from what `read` found.
pub fn plan(target: &Target, wanted: &BTreeMap<Permission, State>, read: &Read) -> BTreeMap<Permission, Route> {
    wanted
        .iter()
        .map(|(permission, state)| {
            let grant = match target {
                Target::Android { api, .. } => android_name(*permission, *api).and_then(|name| read.grants.get(name)),
                _ => None,
            };
            (*permission, route(target, *permission, *state, &read.is(*permission), grant))
        })
        .collect()
}

fn route(target: &Target, permission: Permission, wanted: State, is: &Is, grant: Option<&Grant>) -> Route {
    if let Target::Mac { .. } = target {
        // Not read back: tccutil resets every time.
        return if wanted == State::NotAsked && permission.tccutil_service().is_some() {
            Route::Move { reset: true, then: Then::Nothing }
        } else {
            Route::NotApplied("the Mac reaches not-asked only, through tccutil".into())
        };
    }
    if *is == Is::State(wanted) {
        return Route::Already;
    }
    match is.name() {
        "fixed" => return Route::NotApplied("fixed by the device's policy, which slate can't change".into()),
        "restricted" => {
            return Route::NotApplied(
                "restricted on the device (parental controls or a profile), which slate can't change".into(),
            );
        }
        "unavailable" => return Route::NotApplied("the device doesn't have it".into()),
        _ => {}
    }
    let reset = *is != Is::State(State::NotAsked);
    match target {
        Target::Android { api, .. } => {
            if android_name(permission, *api).is_none() {
                return Route::NotApplied(format!("Android API {api} has no {permission} permission"));
            }
            if *api < PM_FLAGS_FROM {
                return android_before_flags(*api, wanted, is, grant);
            }
            let then = match wanted {
                State::NotAsked => Then::Nothing,
                State::Denied => Then::SetDenied,
                State::Granted => return Route::Move { reset, then: Then::Ask(Answer::Allow) },
                State::Provisional | State::Limited => return Route::NotApplied(format!("Android has no {wanted}")),
            };
            Route::Move { reset: true, then }
        }
        Target::Simulator { .. } => {
            if reset && simctl_service(permission).is_none() {
                return Route::Reinstall(format!("simctl privacy has no {permission} service to reset it"));
            }
            Route::Move { reset, then: forward(wanted) }
        }
        Target::Iphone { .. } => {
            if reset {
                return Route::Reinstall("a real iPhone has no tool to reset it".into());
            }
            Route::Move { reset: false, then: forward(wanted) }
        }
        Target::Mac { .. } => unreachable!("the Mac is routed above"),
    }
}

/// How Android below [`PM_FLAGS_FROM`] reaches `wanted` from `is`, the
/// permission's `dumpsys` line being `grant`: `pm revoke` takes back only a
/// grant the user never answered, `pm grant` overrides a refusal for good,
/// and the rest goes through the app's request.
fn android_before_flags(api: u32, wanted: State, is: &Is, grant: Option<&Grant>) -> Route {
    let has = |flag: &str| grant.is_some_and(|grant| grant.flags.iter().any(|set| set == flag));
    let ask = |answer| Route::Move { reset: false, then: Then::Ask(answer) };
    match (wanted, is.name()) {
        (State::NotAsked, "granted") if !has("USER_SET") && !has("USER_FIXED") => {
            Route::Move { reset: true, then: Then::Nothing }
        }
        (State::NotAsked, _) => Route::Reinstall(format!("Android API {api}'s pm can't clear the user's answer")),
        (State::Granted, "denied") => Route::Move { reset: true, then: Then::Grant },
        (State::Granted, _) => ask(Answer::Allow),
        (State::Denied, "granted") if has("USER_FIXED") => Route::Move { reset: true, then: Then::Nothing },
        (State::Denied, "granted") if has("USER_SET") => {
            Route::Move { reset: true, then: Then::Ask(Answer::DenyForGood) }
        }
        (State::Denied, "granted") => Route::Move { reset: true, then: Then::Ask(Answer::DenyTwice) },
        (State::Denied, "denied-once") => ask(Answer::DenyForGood),
        (State::Denied, _) => ask(Answer::DenyTwice),
        (State::Provisional | State::Limited, _) => Route::NotApplied(format!("Android has no {wanted}")),
    }
}

/// From `not-asked` to `wanted` on iOS.
fn forward(wanted: State) -> Then {
    match wanted {
        State::NotAsked => Then::Nothing,
        State::Granted => Then::Ask(Answer::Allow),
        State::Denied => Then::Ask(Answer::Deny),
        State::Limited => Then::Ask(Answer::Limit),
        State::Provisional => Then::Ask(Answer::Provisional),
    }
}

/// Why a permission only a reinstall reaches isn't applied. With
/// `if-needed` and a device that can reinstall, setup has reinstalled
/// before it gets here.
pub fn reinstall_reason(why: &str, env: &Environment) -> String {
    match (env.reinstall.value, super::reinstall::cannot(env)) {
        (Reinstall::Never, _) => format!("{why}, and reinstall is never"),
        (Reinstall::IfNeeded, Some(cannot)) => format!("{why}, and {cannot}"),
        (Reinstall::IfNeeded, None) => format!("{why}, even after a reinstall"),
    }
}

/// The labels of the button that gives `answer` to `permission`'s prompt
/// on `target`, the wordings of every OS version slate knows, most
/// specific first.
pub fn labels(target: &Target, permission: Permission, answer: Answer) -> &'static [&'static str] {
    match (target, answer) {
        (Target::Android { .. }, Answer::Allow) => match permission {
            Permission::Location => &["While using the app", "Allow only while using the app", "Allow"],
            Permission::Camera | Permission::Microphone => &["While using the app", "Allow"],
            Permission::Photos => &["Allow all", "Allow"],
            _ => &["Allow"],
        },
        (Target::Android { .. }, Answer::Deny) => &["Deny", "Don’t allow", "Don't allow"],
        (_, Answer::DenyForGood) => &["Deny & don’t ask again", "Deny & don't ask again"],
        (_, Answer::Allow) => match permission {
            Permission::Location => &["Allow While Using App", "Allow"],
            Permission::Photos => &["Allow Full Access", "Allow Access to All Photos", "Allow", "OK"],
            Permission::Contacts | Permission::Calendar => &["Allow Full Access", "Allow", "OK"],
            _ => &["Allow", "OK"],
        },
        (_, Answer::Deny) => &["Don't Allow"],
        (_, Answer::Limit) => &["Limit Access…", "Limit Access...", "Select Photos…", "Select Photos..."],
        (_, Answer::Provisional | Answer::DenyTwice) => &[],
    }
}

/// A tool and its arguments.
pub type Command = (&'static str, Vec<String>);

/// The commands that take `permission` back to `not-asked` on `target`,
/// and on to `denied` with [`Then::SetDenied`], or on Android to `granted`
/// with [`Then::Grant`]. On Android from [`PM_FLAGS_FROM`] the user's flags
/// are cleared before every revoke, since a `USER_FIXED` permission can't be
/// asked again.
pub fn reset_commands(target: &Target, permission: Permission, then: Then, read: &Read) -> Vec<Command> {
    let mut commands = Vec::new();
    match target {
        Target::Android { serial, package, api } => {
            let Some(name) = android_name(permission, *api) else { return commands };
            let mut names = vec![name];
            if permission == Permission::Location && read.grants.contains_key(COARSE) {
                names.push(COARSE);
            }
            let pm = |args: &[&str]| ("adb", adb(serial, &[&["shell", "pm"], args].concat()));
            for name in &names {
                if then == Then::Grant {
                    commands.push(pm(&["grant", package, name]));
                    continue;
                }
                if *api >= PM_FLAGS_FROM {
                    commands.push(pm(&["clear-permission-flags", package, name, "user-set", "user-fixed"]));
                }
                commands.push(pm(&["revoke", package, name]));
            }
            if then == Then::SetDenied {
                for name in &names {
                    commands.push(pm(&["set-permission-flags", package, name, "user-set", "user-fixed"]));
                }
            }
        }
        Target::Simulator { device, bundle } => {
            if let Some(service) = simctl_service(permission) {
                commands.push(("xcrun", strings(&["simctl", "privacy", device, "reset", service, bundle])));
            }
        }
        Target::Mac { bundle } => {
            if let Some(service) = permission.tccutil_service() {
                commands.push(("tccutil", strings(&["reset", service, bundle])));
            }
        }
        Target::Iphone { .. } => {}
    }
    commands
}

/// How the record says a reset was made.
fn reset_how(target: &Target, then: Then) -> &'static str {
    match (target, then) {
        (Target::Android { .. }, Then::SetDenied) => "pm set-permission-flags",
        (Target::Android { .. }, Then::Grant) => "pm grant",
        (Target::Android { .. }, _) => "pm revoke",
        (Target::Simulator { .. }, _) => "simctl privacy reset",
        (Target::Mac { .. }, _) => "tccutil reset",
        (Target::Iphone { .. }, _) => "",
    }
}

/// Setup's view of one connected device and app.
pub struct Setup<'a> {
    pub env: &'a Environment,
    pub target: Target,
    /// The app's server, with the device's OS touches.
    pub client: &'a Client,
    /// `adb`, `xcrun` and `tccutil`.
    pub tools: &'a mut dyn Tools,
    /// What a relaunch gives the app to serve with: the connection's.
    pub token: &'a str,
    pub port: u16,
    /// The connection's time and look, which a relaunch gives it again.
    pub look: &'a BTreeMap<String, String>,
    /// How long a prompt is let settle before it's tapped.
    pub settle: Duration,
}

impl Setup<'_> {
    /// What the app has: `GET /permissions`, and on Android
    /// `dumpsys package`. Nothing on the Mac. Stops (exit 4) when the app
    /// doesn't declare a permission the environment wants, before any OS
    /// command runs or the app is asked anything.
    pub fn read(&mut self) -> Result<Read, Exit> {
        if let Target::Mac { .. } = self.target {
            return Ok(Read::default());
        }
        let answer = self.client.permissions().map_err(|failure| match failure {
            Failure::Server { code, .. } if code == "no_endpoint" => Exit::config(
                "the app's server has no GET /permissions: its slate_flutter is older than environments; update it",
            ),
            Failure::Server { .. } => Exit::config(format!("reading the app's permissions: {failure}")),
            Failure::Unreachable(why) => Exit::connect(format!("reading the app's permissions: {why}")),
        })?;
        let app = app_states(&answer).map_err(Exit::config)?;
        let missing = undeclared(&answer, &self.env.permissions.value);
        if !missing.is_empty() {
            return Err(Exit::config(undeclared_message(&self.env.name, &self.target, &missing)));
        }
        let mut read = Read::default();
        if let Target::Android { serial, package, api } = &self.target {
            let dumped = self
                .tools
                .run("adb", &adb(serial, &["shell", "dumpsys", "package", package]), &[])
                .map_err(Exit::connect)?;
            read.grants = dumpsys_grants(&dumped);
            for permission in Permission::ALL {
                let grant = android_name(permission, *api).and_then(|name| read.grants.get(name));
                let is = match (grant, app.get(&permission)) {
                    (Some(grant), _) => android_is(grant),
                    (None, Some(state)) => Is::named(state),
                    (None, None) => continue,
                };
                read.states.insert(permission, is);
            }
        } else {
            read.states = app.iter().map(|(permission, state)| (*permission, Is::named(state))).collect();
        }
        Ok(read)
    }

    /// Whether every permission is still as `record` says, read from the
    /// device. The Mac isn't read, so it is.
    pub fn unchanged(&mut self, record: &Record) -> Result<bool, Exit> {
        if let Target::Mac { .. } = self.target {
            return Ok(true);
        }
        let read = self.read()?;
        Ok(record.permissions.iter().all(|(permission, applied)| read.is(*permission).name() == applied.state))
    }

    /// Reaches every permission the environment names, as far as it can
    /// without a reinstall, and gives the record of it. `previous` is the
    /// record setup wrote last, whose fresh install and keychain it keeps.
    pub fn up(&mut self, mut record: Record) -> Result<Record, Exit> {
        let before = self.read()?;
        let routes = plan(&self.target, &self.env.permissions.value, &before);
        let mut how: BTreeMap<Permission, Vec<String>> = BTreeMap::new();
        let mut failed: BTreeMap<Permission, String> = BTreeMap::new();

        let resets: Vec<(Permission, Then)> = routes
            .iter()
            .filter_map(|(permission, route)| match route {
                Route::Move { reset: true, then } => Some((*permission, *then)),
                _ => None,
            })
            .collect();
        let relaunch = !resets.is_empty() && matches!(self.target, Target::Android { .. } | Target::Simulator { .. });
        if relaunch {
            // Revoking a permission kills the app: stop it first.
            self.stop();
        }
        for (permission, then) in resets {
            for (program, args) in reset_commands(&self.target, permission, then, &before) {
                if let Err(why) = self.tools.run(program, &args, &[]) {
                    failed.insert(permission, why);
                    break;
                }
            }
            if !failed.contains_key(&permission) {
                how.entry(permission).or_default().push(reset_how(&self.target, then).to_owned());
            }
        }
        if relaunch {
            self.launch()?;
        }

        for (permission, route) in &routes {
            let Route::Move { then: Then::Ask(answer), .. } = route else { continue };
            if failed.contains_key(permission) {
                continue;
            }
            match self.ask(*permission, *answer) {
                Ok(done) => how.entry(*permission).or_default().push(done),
                Err(why) => {
                    failed.insert(*permission, why);
                }
            }
        }

        let after = self.read()?;
        let mac = matches!(self.target, Target::Mac { .. });
        let mut permissions = BTreeMap::new();
        let mut not_applied = Vec::new();
        for (permission, route) in routes {
            let wanted = self.env.permissions.value[&permission];
            let mut missed = |state: &str, reason: String| {
                not_applied.push(NotApplied { permission, wanted, state: state.to_owned(), reason });
            };
            let (was, is) = (before.is(permission), after.is(permission));
            match route {
                Route::Reinstall(why) => missed(was.name(), reinstall_reason(&why, self.env)),
                Route::NotApplied(why) => missed(if mac { NOT_READ } else { was.name() }, why),
                Route::Move { .. } if failed.contains_key(&permission) => {
                    missed(if mac { NOT_READ } else { is.name() }, failed.remove(&permission).unwrap_or_default());
                }
                // The Mac isn't read back: tccutil's word is taken.
                Route::Move { .. } if mac => {
                    let how = how.remove(&permission).unwrap_or_default().join(", ");
                    permissions.insert(permission, Applied { wanted, state: wanted.name().into(), how });
                }
                Route::Already | Route::Move { .. } if is == Is::State(wanted) => {
                    let how = how.remove(&permission).map_or_else(|| "already".to_owned(), |steps| steps.join(", "));
                    permissions.insert(permission, Applied { wanted, state: is.name().into(), how });
                }
                Route::Already => {
                    missed(is.name(), format!("it was {wanted}, and was {} once setup was done", is.name()))
                }
                Route::Move { .. } => {
                    let steps = how.remove(&permission).unwrap_or_default().join(", ");
                    missed(is.name(), format!("{steps} left it {}", is.name()));
                }
            }
        }
        record.permissions = permissions;
        record.not_applied = not_applied;
        Ok(record)
    }

    /// Has the app ask for `permission` and answers the prompt, giving how.
    /// The request holds the app's server until the prompt is answered, so
    /// it's sent from another thread while this one taps.
    fn ask(&mut self, permission: Permission, answer: Answer) -> Result<String, String> {
        if answer == Answer::DenyTwice {
            let first = self.ask(permission, Answer::Deny)?;
            let second = self.ask(permission, Answer::DenyForGood)?;
            return Ok(format!("{first}, {second}"));
        }
        let mut body = json!({"request": permission.name(), "timeout": REQUEST_TIMEOUT});
        if answer == Answer::Provisional {
            body["provisional"] = json!(true);
            return self.client.request_permission(&body).map(|_| "app request".into()).map_err(asked);
        }
        let Some(touch) = self.client.touch() else {
            return Err("slate can't answer the OS's prompt on this device".into());
        };
        // The first read starts the touches (WebDriverAgent takes seconds,
        // more when it's first built): start them before the app's request,
        // whose timeout would run out waiting for them.
        touch.elements().map_err(|why| format!("answering the prompt: {}: {why}", touch.name()))?;
        let asking = {
            let client = self.client.clone();
            thread::spawn(move || client.request_permission(&body))
        };
        let tapped = answer_prompt(touch, &self.target, permission, answer, PROMPT_TIMEOUT, self.settle);
        if answer == Answer::Limit
            && let Ok(label) = &tapped
        {
            // iOS opens a photo picker after the limit choice, and answers
            // the app's request only once it's closed. The picker runs in a
            // process of its own, whose buttons the OS's screen read doesn't
            // list, so it can't be closed by a label: relaunching the app
            // closes it with nothing picked, and ends the request with it.
            let relaunched = self.launch();
            let _ = asking.join();
            relaunched.map_err(|exit| format!("closing the photo picker by relaunching the app: {}", exit.message))?;
            return Ok(format!("app request, tapped {label}, closed the picker by relaunching the app"));
        }
        let asked = asking.join().unwrap_or_else(|_| Err(Failure::Unreachable("the request's thread panicked".into())));
        let label = tapped?;
        asked.map_err(self::asked)?;
        Ok(format!("app request, tapped {label}"))
    }

    /// Stops the app, which may not be running.
    pub(super) fn stop(&mut self) {
        let (program, args) = match &self.target {
            Target::Android { serial, package, .. } => ("adb", adb(serial, &["shell", "am", "force-stop", package])),
            Target::Simulator { device, bundle } => ("xcrun", strings(&["simctl", "terminate", device, bundle])),
            Target::Iphone { .. } | Target::Mac { .. } => return,
        };
        let _ = self.tools.run(program, &args, &[]);
    }

    /// Launches the app again with the connection's token (and, on the
    /// simulator, the Mac port; on a real iPhone, the phone's), stopping it
    /// first where it runs, and waits for its server. Android's port forward
    /// and iproxy outlive the app.
    pub(super) fn launch(&mut self) -> Result<(), Exit> {
        match &self.target {
            Target::Android { serial, package, .. } => {
                let resolved = self
                    .tools
                    .run(
                        "adb",
                        &adb(
                            serial,
                            &[
                                "shell",
                                "cmd",
                                "package",
                                "resolve-activity",
                                "--brief",
                                "-c",
                                "android.intent.category.LAUNCHER",
                                package,
                            ],
                        ),
                        &[],
                    )
                    .map_err(Exit::connect)?;
                let activity = resolved.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or_default();
                if !activity.contains('/') {
                    return Err(Exit::connect(format!("{package} has no launcher activity ({})", resolved.trim())));
                }
                let mut start =
                    adb(serial, &["shell", "am", "start", "-W", "-n", activity, "--es", ENV_TOKEN, self.token]);
                start.extend(crate::connect::extras(self.look));
                let started = self.tools.run("adb", &start, &[]).map_err(Exit::connect)?;
                if let Some(error) = started.lines().find(|line| line.starts_with("Error")) {
                    return Err(Exit::connect(format!("am start {activity}: {}", error.trim())));
                }
            }
            Target::Simulator { device, bundle } => {
                let mut env = vec![
                    (format!("SIMCTL_CHILD_{ENV_TOKEN}"), self.token.to_owned()),
                    (format!("SIMCTL_CHILD_{ENV_PORT}"), self.port.to_string()),
                ];
                let zone = self.look.get(Key::Zone.env()).map(|zone| ("TZ", zone));
                let look = self.look.iter().map(|(name, value)| (name.as_str(), value)).chain(zone);
                env.extend(look.map(|(name, value)| (format!("SIMCTL_CHILD_{name}"), value.clone())));
                self.tools
                    .run("xcrun", &strings(&["simctl", "launch", "--terminate-running-process", device, bundle]), &env)
                    .map_err(Exit::connect)?;
            }
            Target::Iphone { udid, bundle, device_port } => {
                let Some(device_port) = device_port else {
                    return Err(Exit::connect(
                        "the connection doesn't say which port the app serves on the phone, so setup can't launch \
                         it again: slate connect again",
                    ));
                };
                let env = crate::connect::device_env(self.token, *device_port, self.look);
                let args = strings(&[
                    "devicectl",
                    "device",
                    "process",
                    "launch",
                    "--device",
                    udid,
                    "--terminate-existing",
                    "-e",
                    &env,
                    bundle,
                ]);
                self.tools
                    .run("xcrun", &args, &[])
                    .map_err(|why| Exit::connect(format!("launching {bundle}: {why}")))?;
            }
            Target::Mac { .. } => return Ok(()),
        }
        crate::connect::wait_for_info(self.client, LAUNCH_TIMEOUT)
            .map(|_| ())
            .map_err(|why| Exit::connect(format!("after setup relaunched the app: {why}")))
    }
}

/// Taps the button of `permission`'s prompt on `target` that gives
/// `answer`, waiting up to `timeout` milliseconds for each screen, and
/// gives the label tapped. On iOS 18 the first photos prompt comes behind
/// an intro, whose [`PHOTOS_INTRO`] is tapped first.
pub fn answer_prompt(
    touch: &dyn Touch,
    target: &Target,
    permission: Permission,
    answer: Answer,
    timeout: u64,
    settle: Duration,
) -> Result<String, String> {
    let wanted = labels(target, permission, answer);
    let answering = |problem: crate::report::Problem| format!("answering the prompt: {}", problem.message);
    if permission != Permission::Photos || matches!(target, Target::Android { .. } | Target::Mac { .. }) {
        return tap_os_any(touch, wanted, timeout, settle).map_err(answering);
    }
    let or_intro: Vec<&str> = wanted.iter().copied().chain([PHOTOS_INTRO]).collect();
    let label = tap_os_any(touch, &or_intro, timeout, settle).map_err(answering)?;
    if label != PHOTOS_INTRO {
        return Ok(label);
    }
    let label = tap_os_any(touch, wanted, timeout, settle).map_err(answering)?;
    Ok(format!("{PHOTOS_INTRO} on the photos intro, then {label}"))
}

fn asked(failure: Failure) -> String {
    format!("the app's request: {failure}")
}

/// Sets `env` up on `connection`'s device, and gives the record, written:
/// the device checked and the build installed first, then the permissions,
/// with a reinstall first when one is needed and allowed, unless nothing was
/// installed and the record at `path` and the device already match. A
/// permission setup didn't reach is in its `not_applied`.
pub fn ensure(env: &Environment, connection: &Connection, path: &std::path::Path) -> Result<Record, Exit> {
    let previous = Record::read(path).map_err(Exit::config)?;
    // The device checked, and the build installed when it has another.
    let ready = super::build::up(env, previous.as_ref(), &mut crate::connect::System)?;
    if let (true, Some(build)) = (ready.installed, &ready.build) {
        eprintln!("slate: env {}: installed {} on {}", env.name, build.path.display(), env.device.value);
    }
    let base = ready.record(env, previous, crate::report::utc(SystemTime::now()));
    let mut tools = crate::procs::Tracked::default();
    let client = connection.client();
    let target = Target::of(&connection.link, &env.app.value, &mut tools)?;
    let mut setup = Setup {
        env,
        target,
        client: &client,
        tools: &mut tools,
        token: &connection.token,
        port: connection.port,
        look: &connection.look,
        settle: slate::steps::OS_SETTLE,
    };
    let keep = super::reinstall::keep_dir(path);
    let record = super::reinstall::permissions(&mut setup, base, ready.installed, &connection.link, &keep)?;
    record.write(path).map_err(Exit::config)?;
    Ok(record)
}

/// `slate env up`.
#[derive(Debug, clap::Args)]
pub struct UpArgs {
    #[command(flatten)]
    pub project: crate::launch::ProjectArgs,
    /// The [env.<name>] of slate.toml to set the device up as.
    #[arg(long, value_name = "NAME")]
    pub env: String,
    /// The connection to the environment's device and app, from slate connect --as.
    #[arg(long, value_name = "NAME", default_value = crate::connect::DEFAULT_NAME)]
    pub to: String,
}

/// `slate env up`: sets the device up as the environment says, writes the
/// record and says what it did. Exits 4 naming each permission it didn't
/// reach.
pub fn up_command(args: &UpArgs) -> Result<(), Exit> {
    let flags = crate::config::Flags { env: Some(args.env.clone()), ..args.project.flags() };
    let settings = crate::config::settings(args.project.config.as_deref(), &[], &flags).map_err(Exit::config)?;
    let env = settings.env.ok_or_else(|| Exit::config(format!("no [env.{}] in slate.toml", args.env)))?;
    let dir = crate::connect::connections_dir().map_err(Exit::config)?;
    let connection = Connection::load(&dir, &args.to).map_err(Exit::connect)?;
    super::matches(&env, &connection.link)
        .map_err(|problem| Exit::config(format!("--env {} --to {}: {problem}", env.name, args.to)))?;
    let path = env.record_path(&crate::launch::home().map_err(Exit::config)?);
    let record = ensure(&env, &connection, &path)?;
    println!("env {} on {} for {}: {}", env.name, record.device, record.app.id, path.display());
    if let Some(reason) = record.fresh_install.as_ref().and_then(|fresh| fresh.reason.as_ref()) {
        println!("  reinstalled: {reason}");
    }
    for (permission, applied) in &record.permissions {
        println!("  {permission}: {} ({})", applied.state, applied.how);
    }
    if record.not_applied.is_empty() {
        return Ok(());
    }
    let mut text = format!("env {}: not applied:", env.name);
    for missed in &record.not_applied {
        text.push_str(&format!(
            "\n  {}: wanted {}, is {}: {}",
            missed.permission, missed.wanted, missed.state, missed.reason
        ));
    }
    Err(Exit::config(text))
}

fn adb(serial: &Option<String>, args: &[&str]) -> Vec<String> {
    let mut all = Vec::new();
    if let Some(serial) = serial {
        all.extend(["-s".to_owned(), serial.clone()]);
    }
    all.extend(strings(args));
    all
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

#[cfg(test)]
#[path = "permissions_tests.rs"]
mod tests;
