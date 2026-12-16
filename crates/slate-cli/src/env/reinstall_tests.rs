//! When setup reinstalls and when it never does, and the commands each
//! platform's reinstall runs, against a fake app server and a scripted
//! `adb`/`xcrun`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::client::Client;
use crate::connect::Tools;
use crate::env::permissions::Target;
use crate::env::{EnvFile, NotApplied, RecordApp, State, Table};
use crate::fake::{self, Fake, Reply};

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const UDID: &str = "10C58C88-F29D-4B4B-9160-338B32728665";
const APP: &str = "com.example.app";
/// The port a relaunch gives the simulator's app.
const PORT: u16 = 7528;

fn env(device: &str, more: &str) -> Environment {
    let text = format!("device = {device}\napp = \"{APP}\"\n{more}");
    let table: EnvFile = toml::from_str(&text).unwrap();
    Environment::resolve("setup", Table { path: Path::new("/p/slate.toml"), env: &table }, None).unwrap()
}

/// The record the build step hands permission setup.
fn base(env: &Environment) -> Record {
    Record {
        env: env.name.clone(),
        device: env.device.value.clone(),
        model: None,
        app: RecordApp { id: APP.into(), version: Some("1.2.0".into()), build: Some("15".into()) },
        build: None,
        written: "2026-12-15T14:01:40Z".into(),
        fresh_install: None,
        keychain: None,
        permissions: BTreeMap::new(),
        not_applied: Vec::new(),
    }
}

type Answer = Box<dyn FnMut(&str, &[String]) -> Result<String, String>>;

/// `adb`, `xcrun` and `ditto`, saying each call and answering with `answer`.
struct Script {
    calls: Arc<Mutex<Vec<String>>>,
    answer: Answer,
}

impl Script {
    fn new(answer: impl FnMut(&str, &[String]) -> Result<String, String> + 'static) -> Self {
        Script { calls: Arc::default(), answer: Box::new(answer) }
    }
}

impl Tools for Script {
    fn run(&mut self, program: &str, args: &[String], env: &[(String, String)]) -> Result<String, String> {
        let env: Vec<String> = env.iter().map(|(name, value)| format!("{name}={value} ")).collect();
        self.calls.lock().unwrap().push(format!("{}{program} {}", env.concat(), args.join(" ")));
        (self.answer)(program, args)
    }

    fn start(&mut self, _: &str, _: &[String], _: &[(String, String)], _: &Path) -> Result<u32, String> {
        unreachable!("setup starts nothing")
    }

    fn stop(&mut self, _: u32) {}
}

/// An app whose `GET /permissions` answers `states`, as the reinstall and
/// the requests leave them.
fn app(states: &Arc<Mutex<Value>>) -> Fake {
    let states = states.clone();
    Fake::start(move |request| match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/info") => Reply::json(200, fake::info(&[])),
        ("GET", "/permissions") => Reply::json(200, json!({"permissions": *states.lock().unwrap()})),
        _ => Reply::error(404, "no_endpoint", "no such endpoint"),
    })
}

static NO_LOOK: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();

fn setup<'a>(env: &'a Environment, target: Target, client: &'a Client, tools: &'a mut Script) -> Setup<'a> {
    Setup { env, target, client, tools, token: TOKEN, port: PORT, look: &NO_LOOK, settle: Duration::ZERO }
}

fn simulator_link() -> Link {
    Link::Simulator { device: UDID.into(), bundle: APP.into(), launched: true }
}

fn simulator() -> Target {
    Target::Simulator { device: UDID.into(), bundle: APP.into() }
}

fn granted() -> Arc<Mutex<Value>> {
    Arc::new(Mutex::new(json!({"camera": {"state": "granted"}, "notifications": {"state": "granted"}})))
}

/// Everything back to `not-asked`, as a fresh install has it.
fn wipe(states: &Arc<Mutex<Value>>) {
    for (_, state) in states.lock().unwrap().as_object_mut().unwrap() {
        *state = json!({"state": "not-asked"});
    }
}

#[test]
fn the_simulator_copies_the_app_out_reinstalls_it_and_a_matching_second_run_plans_no_uninstall() {
    let env = env(
        "{ simulator = \"iPhone 16\" }",
        "permissions = { camera = \"not-asked\", notifications = \"not-asked\", location = \"not-asked\" }\nreinstall = \"if-needed\"",
    );
    let dir = tempfile::tempdir().unwrap();
    let container = dir.path().join("Bundle/Application/A1/Runner.app");
    std::fs::create_dir_all(&container).unwrap();
    let keep = keep_dir(&dir.path().join("environments/sim/com.example.app.json"));
    let copy = keep.join("Runner.app");

    let states = granted();
    states.lock().unwrap()["location"] = json!({"state": "not-asked"});
    let app = app(&states);
    let client = Client::new(app.port, TOKEN);
    let mut tools = {
        let (states, container) = (states.clone(), container.clone());
        Script::new(move |_, args| {
            match args[..2].iter().map(String::as_str).collect::<Vec<_>>()[..] {
                ["simctl", "get_app_container"] => return Ok(format!("{}\n", container.display())),
                ["simctl", "uninstall"] => wipe(&states),
                _ if args.len() == 2 && args[0] == container.display().to_string() => {
                    std::fs::create_dir_all(&args[1]).unwrap();
                }
                _ => {}
            }
            Ok(String::new())
        })
    };
    let calls = tools.calls.clone();
    let mut setup = setup(&env, simulator(), &client, &mut tools);
    let record = permissions(&mut setup, base(&env), false, &simulator_link(), &keep).unwrap();

    assert_eq!(
        *calls.lock().unwrap(),
        [
            format!("xcrun simctl get_app_container {UDID} {APP} app"),
            format!("ditto {} {}", container.display(), copy.display()),
            format!("xcrun simctl terminate {UDID} {APP}"),
            format!("xcrun simctl uninstall {UDID} {APP}"),
            format!("xcrun simctl install {UDID} {}", copy.display()),
            format!(
                "SIMCTL_CHILD_SLATE_TOKEN={TOKEN} SIMCTL_CHILD_SLATE_PORT={PORT} xcrun simctl launch \
                 --terminate-running-process {UDID} {APP}"
            ),
        ],
        "copied out before anything is deleted"
    );
    assert!(!keep.exists(), "the copy goes once the app is back");
    assert_eq!(record.permissions[&Permission::Camera].state, "not-asked");
    assert_eq!(record.permissions[&Permission::Camera].how, "reinstall");
    assert_eq!(record.permissions[&Permission::Notifications].how, "reinstall");
    assert_eq!(record.permissions[&Permission::Location].how, "already", "not-asked before the reinstall too");
    assert_eq!(record.not_applied, []);
    let fresh = record.fresh_install.clone().unwrap();
    assert_eq!(
        fresh.reason.as_deref(),
        Some("notifications wanted not-asked: simctl privacy has no notifications service to reset it")
    );
    assert_eq!(fresh.used_by, None);
    assert_eq!(record.keychain.as_deref(), Some("kept"), "the iOS keychain outlives the uninstall");
    assert!(record.differences(&env, &env.device.value).is_empty());

    // The second run finds the device as the record says: nothing deleted.
    let before = calls.lock().unwrap().len();
    let again = permissions(&mut setup, record.clone(), false, &simulator_link(), &keep).unwrap();
    assert_eq!(calls.lock().unwrap().len(), before, "{:?}", calls.lock().unwrap());
    assert_eq!(again, record);
}

#[test]
fn never_is_never_reinstalled_and_says_so() {
    let env = env("{ simulator = \"iPhone 16\" }", "permissions = { notifications = \"not-asked\" }");
    assert_eq!(env.reinstall.value, Reinstall::Never, "the default");
    let states = granted();
    let app = app(&states);
    let client = Client::new(app.port, TOKEN);
    let mut tools = Script::new(|_, _| Ok(String::new()));
    let calls = tools.calls.clone();
    let mut setup = setup(&env, simulator(), &client, &mut tools);
    let keep = Path::new("/nowhere/app.reinstall");
    let record = permissions(&mut setup, base(&env), true, &simulator_link(), keep).unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        [format!(
            "SIMCTL_CHILD_SLATE_TOKEN={TOKEN} SIMCTL_CHILD_SLATE_PORT={PORT} xcrun simctl launch \
             --terminate-running-process {UDID} {APP}"
        )],
        "only the relaunch after the build step's install"
    );
    assert_eq!(
        record.not_applied,
        [NotApplied {
            permission: Permission::Notifications,
            wanted: State::NotAsked,
            state: "granted".into(),
            reason: "simctl privacy has no notifications service to reset it, and reinstall is never".into()
        }]
    );
    assert_eq!(record.fresh_install, None);
}

#[test]
fn a_state_a_reset_reaches_is_reset_not_reinstalled() {
    let env =
        env("{ simulator = \"iPhone 16\" }", "permissions = { photos = \"not-asked\" }\nreinstall = \"if-needed\"");
    let states = Arc::new(Mutex::new(json!({"photos": {"state": "granted"}})));
    let app = app(&states);
    let client = Client::new(app.port, TOKEN);
    let mut tools = {
        let states = states.clone();
        Script::new(move |_, args| {
            if args.iter().any(|arg| arg == "privacy") {
                wipe(&states);
            }
            Ok(String::new())
        })
    };
    let calls = tools.calls.clone();
    let mut setup = setup(&env, simulator(), &client, &mut tools);
    let record = permissions(&mut setup, base(&env), false, &simulator_link(), Path::new("/nowhere")).unwrap();
    let calls = calls.lock().unwrap();
    assert!(calls.iter().all(|call| !call.contains("uninstall")), "{calls:?}");
    assert_eq!(calls[1], format!("xcrun simctl privacy {UDID} reset photos {APP}"));
    assert_eq!(record.permissions[&Permission::Photos].how, "simctl privacy reset");
    assert_eq!(record.fresh_install, None);
}

#[test]
fn a_real_iphone_with_no_build_is_refused_and_nothing_is_deleted() {
    let env = env("{ ios = \"U1\" }", "permissions = { camera = \"not-asked\" }\nreinstall = \"if-needed\"");
    assert_eq!(cannot(&env).as_deref(), Some("a reinstall on a real iPhone needs build"));
    let states = granted();
    let app = app(&states);
    let client = Client::new(app.port, TOKEN);
    let mut tools = Script::new(|_, _| Ok(String::new()));
    let calls = tools.calls.clone();
    let mut setup = setup(&env, iphone(Some(7528)), &client, &mut tools);
    let link = iphone_link(Some(7528));
    let record = permissions(&mut setup, base(&env), false, &link, Path::new("/nowhere")).unwrap();
    assert_eq!(*calls.lock().unwrap(), Vec::<String>::new());
    assert_eq!(
        record.not_applied[0].reason,
        "a real iPhone has no tool to reset it, and a reinstall on a real iPhone needs build"
    );
}

fn iphone(device_port: Option<u16>) -> Target {
    Target::Iphone { udid: "U1".into(), bundle: APP.into(), device_port }
}

fn iphone_link(device_port: Option<u16>) -> Link {
    Link::Ios { udid: "U1".into(), bundle: APP.into(), iproxy_pid: 777, app_pid: Some(4182), device_port }
}

#[test]
fn a_real_iphone_installs_the_envs_build_and_launches_it_on_its_port() {
    let env = env(
        "{ ios = \"U1\" }",
        "permissions = { camera = \"not-asked\" }\nreinstall = \"if-needed\"\nbuild = \"/builds/Runner.ipa\"",
    );
    let states = granted();
    let app = app(&states);
    let client = Client::new(app.port, TOKEN);
    let mut tools = {
        let states = states.clone();
        Script::new(move |_, args| {
            if args.iter().any(|arg| arg == "uninstall") {
                wipe(&states);
            }
            Ok(String::new())
        })
    };
    let calls = tools.calls.clone();
    let mut setup = setup(&env, iphone(Some(7528)), &client, &mut tools);
    let record = permissions(&mut setup, base(&env), false, &iphone_link(Some(7528)), Path::new("/nowhere")).unwrap();
    let calls = calls.lock().unwrap();
    assert_eq!(
        calls[..2],
        [
            format!("xcrun devicectl device uninstall app --device U1 {APP}"),
            "xcrun devicectl device install app --device U1 /builds/Runner.ipa".to_owned(),
        ]
    );
    assert!(
        calls[2].starts_with("xcrun devicectl device process launch --device U1 --terminate-existing -e {")
            && calls[2].contains(r#""SLATE_PORT":"7528""#)
            && calls[2].contains(&format!(r#""SLATE_TOKEN":"{TOKEN}""#))
            && calls[2].ends_with(APP),
        "{}",
        calls[2]
    );
    assert_eq!(calls.len(), 3);
    assert_eq!(record.permissions[&Permission::Camera].how, "reinstall");
    assert_eq!(record.keychain.as_deref(), Some("kept"));
}

#[test]
fn a_phone_connection_that_never_said_its_port_is_refused_before_anything_is_deleted() {
    let env = env(
        "{ ios = \"U1\" }",
        "permissions = { camera = \"not-asked\" }\nreinstall = \"if-needed\"\nbuild = \"/builds/Runner.ipa\"",
    );
    let states = granted();
    let app = app(&states);
    let client = Client::new(app.port, TOKEN);
    let mut tools = Script::new(|_, _| Ok(String::new()));
    let calls = tools.calls.clone();
    let mut setup = setup(&env, iphone(None), &client, &mut tools);
    let Err(exit) = permissions(&mut setup, base(&env), false, &iphone_link(None), Path::new("/nowhere")) else {
        panic!("reinstalled with no port to launch on");
    };
    assert!(exit.message.contains("slate connect again"), "{}", exit.message);
    assert_eq!(*calls.lock().unwrap(), Vec::<String>::new());
}

#[test]
fn android_reinstalls_for_a_fresh_install_from_the_pulled_apks_and_clears_the_restored_data() {
    let env = env("{ android = \"emulator-5554\" }", "provides = [\"fresh-install\"]\nreinstall = \"if-needed\"");
    let dir = tempfile::tempdir().unwrap();
    let keep = keep_dir(&dir.path().join("com.example.app.json"));
    let remote = "/data/app/~~x/com.example.app-y";
    let empty = Arc::new(Mutex::new(json!({})));
    let app = app(&empty);
    let client = Client::new(app.port, TOKEN);
    let mut tools = Script::new(move |_, args| {
        Ok(match args.iter().position(|arg| arg == "shell" || arg == "pull").map(|at| args[at + 1].as_str()) {
            Some("pm") if args.contains(&"path".to_owned()) => {
                format!("package:{remote}/base.apk\npackage:{remote}/split_config.arm64_v8a.apk\n")
            }
            Some("resolve-activity") | Some("cmd") => "priority=0\ncom.example.app/.MainActivity\n".to_owned(),
            Some(_) if args.contains(&"pull".to_owned()) => {
                std::fs::write(args.last().unwrap(), "apk").unwrap();
                String::new()
            }
            _ => String::new(),
        })
    });
    let calls = tools.calls.clone();
    let target = Target::Android { serial: Some("emulator-5554".into()), package: APP.into(), api: 34 };
    let link = Link::Android { serial: Some("emulator-5554".into()), package: APP.into(), launched: true };
    let mut setup = setup(&env, target, &client, &mut tools);
    let record = permissions(&mut setup, base(&env), false, &link, &keep).unwrap();

    let adb = "adb -s emulator-5554";
    let (base_apk, split) = (keep.join("base.apk"), keep.join("split_config.arm64_v8a.apk"));
    let changes: Vec<String> = calls.lock().unwrap().iter().filter(|call| !call.contains("dumpsys")).cloned().collect();
    assert_eq!(
        changes,
        [
            format!("{adb} shell pm path {APP}"),
            format!("{adb} pull {remote}/base.apk {}", base_apk.display()),
            format!("{adb} pull {remote}/split_config.arm64_v8a.apk {}", split.display()),
            format!("{adb} shell am force-stop {APP}"),
            format!("{adb} uninstall {APP}"),
            format!("{adb} install-multiple {} {}", base_apk.display(), split.display()),
            format!("{adb} shell pm clear {APP}"),
            format!("{adb} shell cmd package resolve-activity --brief -c android.intent.category.LAUNCHER {APP}"),
            format!("{adb} shell am start -W -n com.example.app/.MainActivity --es SLATE_TOKEN {TOKEN}"),
        ]
    );
    let fresh = record.fresh_install.clone().unwrap();
    assert_eq!(fresh.reason.as_deref(), Some("fresh-install: setup hasn't made one"));
    assert_eq!(record.keychain, None, "Android has no keychain to keep");

    // Unused, it's kept: the next run doesn't reinstall.
    let count =
        |calls: &Arc<Mutex<Vec<String>>>| calls.lock().unwrap().iter().filter(|c| c.contains("uninstall")).count();
    let again = permissions(&mut setup, record.clone(), false, &link, &keep).unwrap();
    assert_eq!(count(&calls), 1);
    assert_eq!(again.fresh_install, record.fresh_install);

    // Used up by a test, the next run makes another.
    let used =
        Record { fresh_install: Some(FreshInstall { used_by: Some("login/first launch".into()), ..fresh }), ..record };
    let fresh_again = permissions(&mut setup, used, false, &link, &keep).unwrap();
    assert_eq!(count(&calls), 2);
    let reason = fresh_again.fresh_install.unwrap().reason;
    assert_eq!(reason.as_deref(), Some("fresh-install: login/first launch used the last one"));
}

#[test]
fn nothing_is_deleted_when_the_app_cant_be_copied_out() {
    let env = env(
        "{ simulator = \"iPhone 16\" }",
        "permissions = { notifications = \"not-asked\" }\nreinstall = \"if-needed\"",
    );
    let states = granted();
    let app = app(&states);
    let client = Client::new(app.port, TOKEN);
    let dir = tempfile::tempdir().unwrap();
    let keep = keep_dir(&dir.path().join("app.json"));
    // `ditto` says it copied, but nothing is there.
    let mut tools = Script::new(|_, args| match args.get(1).map(String::as_str) {
        Some("get_app_container") => Ok("/gone/Runner.app\n".into()),
        _ => Ok(String::new()),
    });
    let calls = tools.calls.clone();
    let mut setup = setup(&env, simulator(), &client, &mut tools);
    let Err(exit) = permissions(&mut setup, base(&env), false, &simulator_link(), &keep) else {
        panic!("reinstalled without a copy");
    };
    assert!(exit.message.contains("so nothing was deleted"), "{}", exit.message);
    assert!(exit.message.contains("isn't there after copying it"), "{}", exit.message);
    assert!(calls.lock().unwrap().iter().all(|call| !call.contains("uninstall")));
}

#[test]
fn a_failed_install_keeps_the_copy_and_says_where() {
    let env = env(
        "{ simulator = \"iPhone 16\" }",
        "permissions = { notifications = \"not-asked\" }\nreinstall = \"if-needed\"",
    );
    let states = granted();
    let app = app(&states);
    let client = Client::new(app.port, TOKEN);
    let dir = tempfile::tempdir().unwrap();
    let keep = keep_dir(&dir.path().join("app.json"));
    let mut tools = Script::new(|program, args| match (program, args.get(1).map(String::as_str)) {
        (_, Some("get_app_container")) => Ok("/apps/Runner.app\n".into()),
        ("ditto", _) => std::fs::create_dir_all(&args[1]).map(|_| String::new()).map_err(|error| error.to_string()),
        (_, Some("install")) => Err("simctl install: no space left".into()),
        _ => Ok(String::new()),
    });
    let mut setup = setup(&env, simulator(), &client, &mut tools);
    let Err(exit) = permissions(&mut setup, base(&env), false, &simulator_link(), &keep) else {
        panic!("the install failed");
    };
    assert_eq!(
        exit.message,
        format!(
            "{APP} was uninstalled, and installing it again failed: simctl install: no space left. The copy is kept \
             in {}",
            keep.display()
        )
    );
    assert!(keep.join("Runner.app").is_dir());
}

#[test]
fn only_if_needed_on_a_device_that_can_install_again_gives_a_reason() {
    let routes = BTreeMap::from([(Permission::Camera, Route::Reinstall("no reset".into()))]);
    let wants = "permissions = { camera = \"not-asked\" }\n";
    let never = env("{ simulator = \"S\" }", wants);
    assert_eq!(reason(&never, &base(&never), &routes), None);
    let mac = env("{ mac = true }", &format!("{wants}reinstall = \"if-needed\""));
    assert_eq!(cannot(&mac).as_deref(), Some("the Mac installs nothing to reinstall"));
    assert_eq!(reason(&mac, &base(&mac), &routes), None);
    let simulator = env("{ simulator = \"S\" }", &format!("{wants}reinstall = \"if-needed\""));
    assert_eq!(reason(&simulator, &base(&simulator), &routes).as_deref(), Some("camera wanted not-asked: no reset"));
    let already = BTreeMap::from([(Permission::Camera, Route::Already)]);
    assert_eq!(reason(&simulator, &base(&simulator), &already), None, "a matching state plans no uninstall");
}

#[test]
fn android_installs_one_apk_with_install_and_the_envs_build_as_given() {
    let link = Link::Android { serial: None, package: APP.into(), launched: false };
    let (delete, install) = commands(&link, &[PathBuf::from("/b/app-release.apk")]);
    let line = |(program, args): &Command| format!("{program} {}", args.join(" "));
    assert_eq!(delete.iter().map(line).collect::<Vec<_>>(), [format!("adb uninstall {APP}")]);
    assert_eq!(
        install.iter().map(line).collect::<Vec<_>>(),
        ["adb install /b/app-release.apk".to_owned(), format!("adb shell pm clear {APP}")]
    );
    assert_eq!(commands(&Link::Mac { app_pid: None }, &[]), (Vec::new(), Vec::new()));
}

#[test]
fn the_app_is_launched_again_after_the_build_is_installed_over_it_before_anything_is_read() {
    let env = env("{ android = \"emulator-5554\" }", "permissions = { camera = \"granted\" }");
    let states = granted();
    let app = app(&states);
    let client = Client::new(app.port, TOKEN);
    let mut tools = Script::new(|_, args| {
        Ok(if args.iter().any(|arg| arg == "resolve-activity") {
            format!("priority=0\n{APP}/.MainActivity\n")
        } else if args.iter().any(|arg| arg == "dumpsys") {
            "      runtime permissions:\n        android.permission.CAMERA: granted=true, flags=[ USER_SET ]\n".into()
        } else {
            String::new()
        })
    });
    let calls = tools.calls.clone();
    let target = Target::Android { serial: Some("emulator-5554".into()), package: APP.into(), api: 29 };
    let mut setup = setup(&env, target, &client, &mut tools);
    let link = Link::Android { serial: Some("emulator-5554".into()), package: APP.into(), launched: true };
    let record = permissions(&mut setup, base(&env), true, &link, Path::new("/nowhere")).unwrap();
    let calls = calls.lock().unwrap();
    let adb = "adb -s emulator-5554 shell";
    assert_eq!(
        calls[..3],
        [
            format!("{adb} cmd package resolve-activity --brief -c android.intent.category.LAUNCHER {APP}"),
            format!("{adb} am start -W -n {APP}/.MainActivity --es SLATE_TOKEN {TOKEN}"),
            format!("{adb} dumpsys package {APP}"),
        ]
    );
    assert_eq!(record.permissions[&Permission::Camera].how, "already");
}
