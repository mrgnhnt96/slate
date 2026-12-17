//! An environment's device checked and its build installed, against
//! scripted `adb`, `xcrun` and `plutil`.

use std::collections::BTreeMap;

use serde_json::json;

use super::*;
use crate::env::{EnvFile, Table};

/// Answers each tool call with the answer of the first key it starts with
/// (`adb -s emu-1 get-state`), an empty success when none, and keeps the
/// calls.
#[derive(Default)]
struct Script {
    answers: Vec<(String, Result<String, String>)>,
    calls: Vec<String>,
}

impl Script {
    fn new(answers: &[(&str, Result<&str, &str>)]) -> Self {
        let answers = answers
            .iter()
            .map(|(key, answer)| ((*key).to_owned(), answer.map(str::to_owned).map_err(str::to_owned)))
            .collect();
        Self { answers, calls: Vec::new() }
    }

    /// Answers `key` with `answer` ahead of every answer it had.
    fn first(&mut self, key: &str, answer: Result<&str, &str>) {
        self.answers.insert(0, (key.to_owned(), answer.map(str::to_owned).map_err(str::to_owned)));
    }

    /// The calls that change the device.
    fn installs(&self) -> Vec<&str> {
        self.calls.iter().map(String::as_str).filter(|call| call.contains(" install")).collect()
    }
}

impl Tools for Script {
    fn run(&mut self, program: &str, args: &[String], env: &[(String, String)]) -> Result<String, String> {
        let line = format!("{program} {}", args.join(" "));
        self.calls.push(line.clone());
        // Archives are unpacked for real.
        if program == "ditto" || program == "tar" {
            return crate::connect::System.run(program, args, env);
        }
        let found = self.answers.iter().find(|(key, _)| line.starts_with(key.as_str()));
        found.map_or(Ok(String::new()), |(_, answer)| answer.clone())
    }

    fn start(&mut self, program: &str, _: &[String], _: &[(String, String)], _: &Path) -> Result<u32, String> {
        panic!("setup starts nothing: {program}")
    }

    fn stop(&mut self, _: u32) {}
}

fn environment(table: &str, dir: &Path) -> Environment {
    let file: EnvFile = toml::from_str(table).unwrap();
    let path = dir.join("slate.toml");
    Environment::resolve("e", Table { path: &path, env: &file }, None).unwrap()
}

fn record(env: &Environment, version: &str, build: &str, sha256: Option<&str>) -> Record {
    Record {
        env: env.name.clone(),
        device: env.device.value.clone(),
        model: None,
        app: RecordApp { id: env.app.value.clone(), version: Some(version.into()), build: Some(build.into()) },
        build: sha256.map(|sha256| RecordBuild { path: "old".into(), sha256: Some(sha256.into()) }),
        written: "2026-12-15T14:02:11Z".into(),
        fresh_install: None,
        keychain: None,
        permissions: BTreeMap::new(),
        not_applied: Vec::new(),
    }
}

const DUMPSYS: &str = "Packages:\n  Package [com.x] (4c1d2e):\n    userId=10190\n    versionCode=15 minSdk=21 \
                       targetSdk=34\n    versionName=1.2.0\n    signatures=PackageSignatures{…}\n";

fn sha256_of(text: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, text).as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// An Android emulator with com.x 1.2.0 (15) installed, its APK `on_device`.
fn android(on_device: &str) -> Script {
    Script::new(&[
        ("adb -s emu-1 get-state", Ok("device\n")),
        ("adb -s emu-1 shell getprop ro.product.model", Ok("sdk_gphone64_arm64\n")),
        ("adb -s emu-1 shell dumpsys package com.x", Ok(DUMPSYS)),
        ("adb -s emu-1 shell pm path com.x", Ok("package:/data/app/~~a/com.x-1/base.apk\n")),
        ("adb -s emu-1 shell sha256sum /data/app/~~a/com.x-1/base.apk", Ok(on_device)),
    ])
}

#[test]
fn android_installs_a_build_the_device_doesn_t_have_over_the_app() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("app.apk"), b"new").unwrap();
    let env = environment("device = { android = \"emu-1\" }\napp = \"com.x\"\nbuild = \"app.apk\"", dir.path());
    let mut script = android(&format!("{}  /data/app/base.apk\n", sha256_of(b"old")));
    let ready = up(&env, None, &mut script).unwrap();
    let apk = dir.path().join("app.apk");
    assert_eq!(script.installs(), [format!("adb -s emu-1 install -r {}", apk.display())], "never an uninstall");
    assert!(ready.installed);
    assert_eq!(ready.model.as_deref(), Some("sdk_gphone64_arm64"));
    assert_eq!(ready.app, RecordApp { id: "com.x".into(), version: Some("1.2.0".into()), build: Some("15".into()) });
    assert_eq!(ready.build, Some(RecordBuild { path: apk, sha256: Some(sha256_of(b"new")) }));
}

#[test]
fn android_leaves_the_build_the_device_has() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("app.apk"), b"same").unwrap();
    let env = environment("device = { android = \"emu-1\" }\napp = \"com.x\"\nbuild = \"app.apk\"", dir.path());
    let mut script = android(&format!("{}  /data/app/base.apk\n", sha256_of(b"same")));
    let ready = up(&env, None, &mut script).unwrap();
    assert!(script.installs().is_empty(), "{:?}", script.calls);
    assert!(!ready.installed);
    // Where the device can't hash its APK, the record's hash and the
    // installed numbers say it.
    let mut script = android("sha256sum: not found");
    script.first("adb -s emu-1 shell sha256sum", Err("sha256sum: not found"));
    let before = record(&env, "1.2.0", "15", Some(&sha256_of(b"same")));
    up(&env, Some(&before), &mut script).unwrap();
    assert!(script.installs().is_empty(), "{:?}", script.calls);
    // A record of another build, or of numbers the app doesn't have now.
    for before in [record(&env, "1.2.0", "15", Some("other")), record(&env, "1.2.0", "14", Some(&sha256_of(b"same")))] {
        let mut script = android("");
        script.first("adb -s emu-1 shell sha256sum", Err("sha256sum: not found"));
        assert!(up(&env, Some(&before), &mut script).unwrap().installed);
    }
}

#[test]
fn android_stops_before_an_install_that_would_replace_the_app() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("app.apk"), b"new").unwrap();
    let env = environment("device = { android = \"emu-1\" }\napp = \"com.x\"\nbuild = \"app.apk\"", dir.path());
    let mut script = android("");
    script.first("adb -s emu-1 install", Err("adb failed: Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: …]"));
    let Stop::Refused(why) = up(&env, None, &mut script).unwrap_err() else { panic!("not refused") };
    assert!(why.starts_with("env e: installing "), "{why}");
    assert!(
        why.ends_with(
            "would replace com.x rather than update it: it's signed with another key than the installed app. \
             That deletes the app's data and permissions, which is a reinstall, and reinstall is never"
        ),
        "{why}"
    );
    let mut script = android("");
    script.first("adb -s emu-1 install", Err("Failure [INSTALL_FAILED_VERSION_DOWNGRADE]"));
    let Stop::Refused(why) = up(&env, None, &mut script).unwrap_err() else { panic!("not refused") };
    assert!(why.contains("it's older than the installed app"), "{why}");
    assert!(!script.calls.iter().any(|call| call.contains("uninstall")));
}

#[test]
fn android_says_what_it_can_t_install_or_reach() {
    let dir = tempfile::tempdir().unwrap();
    let env = |build: &str| {
        environment(&format!("device = {{ android = \"emu-1\" }}\napp = \"com.x\"\nbuild = \"{build}\""), dir.path())
    };
    let refused = |env: &Environment| match up(env, None, &mut android("")).unwrap_err() {
        Stop::Refused(why) => why,
        other => panic!("{other:?}"),
    };
    let why = refused(&env("Runner.app"));
    assert!(why.contains("isn't one an Android device installs: an .apk, .aab or .apks"), "{why}");
    assert!(refused(&env("missing.apk")).contains("isn't there: build the app first"));
    let mut gone = android("");
    gone.first("adb -s emu-1 get-state", Err("adb: device 'emu-1' not found"));
    let stop = up(&env("app.apk"), None, &mut gone).unwrap_err();
    assert_eq!(
        stop,
        Stop::Unreachable(
            "env e: { android = \"emu-1\" } isn't connected: adb doesn't have it (adb: device 'emu-1' not found). \
             Slate doesn't start emulators"
                .into()
        )
    );
    assert_eq!(gone.calls.len(), 1, "nothing else is tried");
    let mut offline = android("");
    offline.first("adb -s emu-1 get-state", Ok("offline\n"));
    assert!(
        matches!(up(&env("app.apk"), None, &mut offline), Err(Stop::Unreachable(why)) if why.contains("is offline"))
    );
}

#[test]
fn without_a_build_the_device_must_have_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let env = environment("device = { android = \"emu-1\" }\napp = \"com.x\"", dir.path());
    let ready = up(&env, None, &mut android("")).unwrap();
    assert_eq!((ready.build, ready.installed, ready.app.build), (None, false, Some("15".into())));
    let mut missing = android("");
    missing.first("adb -s emu-1 shell dumpsys package com.x", Ok("Unable to find package: com.x\n"));
    assert_eq!(
        up(&env, None, &mut missing).unwrap_err(),
        Stop::Unreachable(
            "env e: com.x isn't installed on { android = \"emu-1\" }, and the env names no build to install".into()
        )
    );
}

fn simulators() -> String {
    json!({"devices": {
        "com.apple.CoreSimulator.SimRuntime.iOS-18-2": [
            {"udid": "AAAA", "name": "iPhone 16", "state": "Booted"},
            {"udid": "BBBB", "name": "iPhone 15", "state": "Shutdown"},
        ],
        "com.apple.CoreSimulator.SimRuntime.iOS-17-5": [
            {"udid": "CCCC", "name": "iPhone 16", "state": "Shutdown"},
        ]
    }})
    .to_string()
}

fn plist(id: &str, version: &str, build: &str) -> String {
    json!({"CFBundleIdentifier": id, "CFBundleShortVersionString": version, "CFBundleVersion": build}).to_string()
}

/// A simulator with com.x 1.2.0 (15) installed, and a build of `built`.
fn simulator(app: &Path, built: &str) -> Script {
    Script::new(&[
        ("xcrun simctl list devices -j", Ok(&simulators())),
        ("xcrun simctl get_app_container AAAA com.x app", Ok("/sim/Runner.app\n")),
        ("plutil -convert json -o - /sim/Runner.app/Info.plist", Ok(&plist("com.x", "1.2.0", "15"))),
        (&format!("plutil -convert json -o - {}/Info.plist", app.display()), Ok(built)),
    ])
}

fn runner_app(dir: &Path) -> PathBuf {
    let app = dir.join("Runner.app");
    std::fs::create_dir_all(app.join("Frameworks")).unwrap();
    std::fs::write(app.join("Runner"), b"binary").unwrap();
    std::fs::write(app.join("Frameworks/App"), b"dart").unwrap();
    app
}

#[test]
fn a_simulator_is_found_booted_by_its_name_and_gets_the_build_by_its_udid() {
    let dir = tempfile::tempdir().unwrap();
    let app = runner_app(dir.path());
    let env =
        environment("device = { simulator = \"iPhone 16\" }\napp = \"com.x\"\nbuild = \"Runner.app\"", dir.path());
    let mut script = simulator(&app, &plist("com.x", "1.2.0", "16"));
    let ready = up(&env, None, &mut script).unwrap();
    assert_eq!(script.installs(), [format!("xcrun simctl install AAAA {}", app.display())]);
    assert_eq!(ready.model.as_deref(), Some("iPhone 16"));
    assert_eq!(ready.app.build.as_deref(), Some("16"), "the build's numbers");
    let hash = hash(&app).unwrap();
    assert_eq!(ready.build.as_ref().unwrap().sha256.as_deref(), Some(hash.as_str()));
    // The next setup, with the app as the record says, installs nothing.
    let before = ready.record(&env, None, "now".into());
    let mut again = simulator(&app, &plist("com.x", "1.2.0", "16"));
    again.first("plutil -convert json -o - /sim/Runner.app/Info.plist", Ok(&plist("com.x", "1.2.0", "16")));
    assert!(!up(&env, Some(&before), &mut again).unwrap().installed);
    assert!(again.installs().is_empty(), "{:?}", again.calls);
    // A file changed in the .app is a new build, its numbers the same.
    std::fs::write(app.join("Frameworks/App"), b"dart, changed").unwrap();
    let mut changed = simulator(&app, &plist("com.x", "1.2.0", "16"));
    changed.first("plutil -convert json -o - /sim/Runner.app/Info.plist", Ok(&plist("com.x", "1.2.0", "16")));
    assert!(up(&env, Some(&before), &mut changed).unwrap().installed);
}

#[test]
fn a_simulator_stops_on_another_app_an_older_build_or_one_that_isn_t_booted() {
    let dir = tempfile::tempdir().unwrap();
    let app = runner_app(dir.path());
    let env = |device: &str, build: &str| {
        environment(
            &format!("device = {{ simulator = \"{device}\" }}\napp = \"com.x\"\nbuild = \"{build}\""),
            dir.path(),
        )
    };
    let first = env("iPhone 16", "Runner.app");
    let stop = up(&first, None, &mut simulator(&app, &plist("com.y", "1.2.0", "16"))).unwrap_err();
    assert_eq!(stop, Stop::Refused(format!("env e: build {} is com.y, and the env's app is com.x", app.display())));
    let mut older = simulator(&app, &plist("com.x", "1.1.0", "9"));
    let Stop::Refused(why) = up(&first, None, &mut older).unwrap_err() else { panic!() };
    assert!(why.contains("its build number 9 is older than the installed 15"), "{why}");
    assert!(older.installs().is_empty());
    std::fs::write(dir.path().join("Runner.apk"), b"apk").unwrap();
    let Stop::Refused(why) = up(&env("iPhone 16", "Runner.apk"), None, &mut simulator(&app, "")).unwrap_err() else {
        panic!()
    };
    assert!(why.contains("a simulator installs: an .app or .ipa"), "{why}");
    let unreachable = |device: &str| match up(&env(device, "Runner.app"), None, &mut simulator(&app, "")) {
        Err(Stop::Unreachable(why)) => why,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        unreachable("iPhone 15"),
        "env e: simulator iPhone 15 isn't booted, and Slate doesn't boot simulators: boot it, then run again"
    );
    assert!(unreachable("BBBB").contains("isn't booted"), "by its udid too");
    assert!(unreachable("Pixel 9").contains("simctl has no simulator Pixel 9; a real iPhone is device = { ios"));
}

#[test]
fn two_booted_simulators_of_one_name_want_a_udid() {
    let listed = json!({"devices": {"r": [
        {"udid": "AAAA", "name": "iPhone 16", "state": "Booted"},
        {"udid": "DDDD", "name": "iPhone 16", "state": "Booted"},
    ]}})
    .to_string();
    assert_eq!(
        booted_simulator(&listed, "iPhone 16"),
        Err(Stop::Refused("2 booted simulators are named iPhone 16 (AAAA, DDDD): name one by its udid".into()))
    );
    assert_eq!(booted_simulator(&listed, "dddd"), Ok(("DDDD".into(), "iPhone 16".into())));
}

fn iphones(pairing: &str, tunnel: &str) -> String {
    json!({"result": {"devices": [{
        "hardwareProperties": {"udid": "00008110-X", "marketingName": "iPhone 13"},
        "deviceProperties": {"name": "Test iPhone", "osVersionNumber": "18.2"},
        "connectionProperties": {"pairingState": pairing, "tunnelState": tunnel}
    }]}})
    .to_string()
}

fn apps(build: &str) -> String {
    json!({"result": {"apps": [{"bundleIdentifier": "com.x", "version": "1.2.0", "bundleVersion": build}]}}).to_string()
}

const APPS: &str = "xcrun devicectl device info apps --device 00008110-X --bundle-id com.x -q --json-output -";

#[test]
fn an_iphone_gets_an_ipa_installed_and_its_numbers_read_back() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Runner.ipa"), b"zip").unwrap();
    let env = environment("device = { ios = \"00008110-X\" }\napp = \"com.x\"\nbuild = \"Runner.ipa\"", dir.path());
    let ipa = dir.path().join("Runner.ipa");
    let mut installing = Script::new(&[
        ("xcrun devicectl list devices", Ok(&iphones("paired", "connected"))),
        ("xcrun devicectl device install app", Ok("")),
        (APPS, Ok(&apps("15"))),
    ]);
    let ready = up(&env, None, &mut installing).unwrap();
    assert_eq!(
        installing.installs(),
        [format!("xcrun devicectl device install app --device 00008110-X {}", ipa.display())]
    );
    assert_eq!(ready.model.as_deref(), Some("Test iPhone"));
    assert_eq!(ready.app.version.as_deref(), Some("1.2.0"));
    // The record of that install leaves the phone as it is next time.
    let before = ready.record(&env, None, "now".into());
    let mut script =
        Script::new(&[("xcrun devicectl list devices", Ok(&iphones("paired", "connected"))), (APPS, Ok(&apps("15")))]);
    assert!(!up(&env, Some(&before), &mut script).unwrap().installed);
    assert!(script.installs().is_empty(), "{:?}", script.calls);
}

#[test]
fn an_iphone_signed_by_another_team_is_a_reinstall() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Runner.ipa"), b"zip").unwrap();
    let env = environment(
        "device = { ios = \"00008110-X\" }\napp = \"com.x\"\nbuild = \"Runner.ipa\"\nreinstall = \"if-needed\"",
        dir.path(),
    );
    let mut script = Script::new(&[
        ("xcrun devicectl list devices", Ok(&iphones("paired", "connected"))),
        (APPS, Ok(&apps("15"))),
        ("xcrun devicectl device install app", Err("ERROR: MismatchedApplicationIdentifierEntitlement")),
    ]);
    let Stop::Refused(why) = up(&env, None, &mut script).unwrap_err() else { panic!() };
    assert!(why.contains("it's signed differently from the installed app"), "{why}");
    assert!(why.ends_with("which is a reinstall, and setup doesn't reinstall for a build yet"), "{why}");
}

#[test]
fn an_iphone_that_isn_t_there_or_paired_stops_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let env = environment("device = { ios = \"00008110-X\" }\napp = \"com.x\"", dir.path());
    let unreachable = |listed: String| {
        let mut script = Script::new(&[("xcrun devicectl list devices", Ok(&listed))]);
        match up(&env, None, &mut script) {
            Err(Stop::Unreachable(why)) => why,
            other => panic!("{other:?}"),
        }
    };
    assert!(unreachable(iphones("unpaired", "disconnected")).ends_with("isn't paired with this Mac"));
    assert!(unreachable(iphones("paired", "unavailable")).contains("isn't connected"));
    assert!(unreachable(json!({"result": {"devices": []}}).to_string()).contains("devicectl has no iPhone 00008110-X"));
    let mut fine = Script::new(&[("xcrun devicectl list devices", Ok(&iphones("paired", "disconnected")))]);
    fine.answers.push((APPS.into(), Ok(apps("15"))));
    assert_eq!(up(&env, None, &mut fine).unwrap().app.build.as_deref(), Some("15"));
}

#[test]
fn a_build_from_a_url_is_fetched_into_the_cache_and_installed_from_there() {
    let (base, served) = crate::builds::tests::server();
    served.set(b"new", Some("v1"));
    let home = tempfile::tempdir().unwrap();
    let cache = || Ok(Cache::at(home.path().join("builds")));
    let table = format!("device = {{ android = \"emu-1\" }}\napp = \"com.x\"\nbuild = \"{base}/app-release.apk\"");
    let env = environment(&table, Path::new("/p"));
    let mut script = android(&format!("{}  /data/app/base.apk\n", sha256_of(b"old")));

    let ready = up_from(&env, None, &mut script, cache).unwrap();

    let apk = ready.build.as_ref().unwrap().path.clone();
    assert!(apk.starts_with(home.path().join("builds")) && apk.ends_with("app-release.apk"), "{}", apk.display());
    assert_eq!(script.installs(), [format!("adb -s emu-1 install -r {}", apk.display())]);
    assert_eq!(ready.build.unwrap().sha256, Some(sha256_of(b"new")));

    served.down.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut script = android(&format!("{}  /data/app/base.apk\n", sha256_of(b"new")));
    let ready = up_from(&env, None, &mut script, cache).unwrap();
    assert!(!ready.installed, "the cached copy, offline, is the one the device has");

    let gone = environment(&table.replace("app-release", "other"), Path::new("/p"));
    let stop = up_from(&gone, None, &mut script, cache).unwrap_err();
    assert!(matches!(&stop, Stop::Unreachable(why) if why.starts_with("env e: fetching")), "{stop:?}");
}

/// Runs `program` in `dir`, which must succeed.
fn sh(dir: &Path, program: &str, args: &[&str]) {
    let status = std::process::Command::new(program).args(args).current_dir(dir).status().unwrap();
    assert!(status.success(), "{program} {args:?}");
}

#[test]
fn an_archived_apk_is_unpacked_once_and_kept_by_the_archive_s_hash() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let cache = || Ok(Cache::at(home.path().join("builds")));
    std::fs::create_dir_all(dir.path().join("out/release")).unwrap();
    std::fs::write(dir.path().join("out/release/app-release.apk"), b"new").unwrap();
    sh(dir.path(), "tar", &["-czf", "app.tar.gz", "out"]);
    let env = environment("device = { android = \"emu-1\" }\napp = \"com.x\"\nbuild = \"app.tar.gz\"", dir.path());
    let mut script = android(&format!("{}  /data/app/base.apk\n", sha256_of(b"old")));

    let ready = up_from(&env, None, &mut script, cache).unwrap();

    let sha256 = hash(&dir.path().join("app.tar.gz")).unwrap();
    let apk = home.path().join("builds/unpacked").join(&sha256).join("out/release/app-release.apk");
    assert_eq!(script.installs(), [format!("adb -s emu-1 install -r {}", apk.display())]);
    let build = ready.build.unwrap();
    assert_eq!(build, RecordBuild { path: dir.path().join("app.tar.gz"), sha256: Some(sha256) }, "the archive's");
    // The device has the APK in it: nothing is unpacked or installed.
    let mut again = android(&format!("{}  /data/app/base.apk\n", sha256_of(b"new")));
    assert!(!up_from(&env, None, &mut again, cache).unwrap().installed);
    assert!(!again.calls.iter().any(|call| call.starts_with("tar")), "{:?}", again.calls);
}

#[test]
fn a_simulator_installs_the_app_in_an_ipa() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let cache = || Ok(Cache::at(home.path().join("builds")));
    runner_app(&dir.path().join("stage/Payload"));
    std::fs::create_dir_all(dir.path().join("stage/Payload/Runner.app/Frameworks/Flutter.framework")).unwrap();
    sh(dir.path(), "ditto", &["-c", "-k", "stage", "Runner.ipa"]);
    let env = environment("device = { simulator = \"AAAA\" }\napp = \"com.x\"\nbuild = \"Runner.ipa\"", dir.path());
    let mut script = Script::new(&[
        ("xcrun simctl list devices -j", Ok(&simulators())),
        ("xcrun simctl get_app_container", Err("No such app")),
        ("plutil -extract CFBundleExecutable", Ok("Runner\n")),
        ("xcrun vtool -show-build", Ok("Load command 9\n      cmd LC_BUILD_VERSION\n platform IOSSIMULATOR\n")),
        ("plutil -convert json -o - /", Ok(&plist("com.x", "1.2.0", "16"))),
    ]);

    let ready = up_from(&env, None, &mut script, cache).unwrap();

    let sha256 = hash(&dir.path().join("Runner.ipa")).unwrap();
    let app = home.path().join("builds/unpacked").join(&sha256).join(".slate/ipa/Payload/Runner.app");
    assert_eq!(script.installs(), [format!("xcrun simctl install AAAA {}", app.display())]);
    assert_eq!(ready.build.unwrap().path, dir.path().join("Runner.ipa"), "the record names the build as given");
}

#[test]
fn the_mac_launches_an_app_s_executable_and_keeps_the_build_s_hash() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let cache = || Ok(Cache::at(home.path().join("builds")));
    let macos = dir.path().join("Demo.app/Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    std::fs::write(macos.join("demo"), b"bin").unwrap();
    let env = environment("device = { mac = true }\napp = \"com.x\"\nbuild = \"Demo.app\"", dir.path());
    let mut script = Script::new(&[("plutil -extract CFBundleExecutable", Ok("demo\n"))]);
    let ready = up_from(&env, None, &mut script, cache).unwrap();
    let sha256 = hash(&dir.path().join("Demo.app")).unwrap();
    assert_eq!(ready.build, Some(RecordBuild { path: macos.join("demo"), sha256: Some(sha256) }));
    assert!(!ready.installed);
}

#[test]
fn the_mac_installs_nothing_and_keeps_the_build_s_path() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("app"), b"bin").unwrap();
    let env = environment("device = { mac = true }\napp = \"com.x\"\nbuild = \"app\"", dir.path());
    let mut script = Script::default();
    let ready = up(&env, None, &mut script).unwrap();
    assert!(script.calls.is_empty());
    assert_eq!(ready.build, Some(RecordBuild { path: dir.path().join("app"), sha256: None }));
    let gone = environment("device = { mac = true }\napp = \"com.x\"\nbuild = \"nope\"", dir.path());
    assert!(matches!(up(&gone, None, &mut script), Err(Stop::Refused(why)) if why.contains("isn't there")));
}

#[test]
fn a_record_takes_the_device_and_build_and_keeps_the_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let env = environment("device = { android = \"emu-1\" }\napp = \"com.x\"", dir.path());
    let ready = Ready {
        model: Some("Pixel 9".into()),
        app: RecordApp { id: "com.x".into(), version: Some("2.0".into()), build: Some("20".into()) },
        build: Some(RecordBuild { path: "/b/app.apk".into(), sha256: Some("ab".into()) }),
        installed: true,
    };
    let mut before = record(&env, "1.2.0", "15", None);
    before.env = "other".into();
    before.permissions.insert(
        crate::env::Permission::Camera,
        crate::env::Applied { wanted: crate::env::State::Granted, state: "granted".into(), how: "already".into() },
    );
    let record = ready.record(&env, Some(before), "2026-12-15T15:00:00Z".into());
    assert_eq!((record.env.as_str(), record.model.as_deref()), ("e", Some("Pixel 9")));
    assert_eq!(record.app, ready.app);
    assert_eq!(record.build, ready.build);
    assert_eq!(record.written, "2026-12-15T15:00:00Z");
    assert_eq!(record.permissions.len(), 1, "setting permissions is apart");
    let text = serde_json::to_value(&record).unwrap();
    assert_eq!(text["build"], json!({"path": "/b/app.apk", "sha256": "ab"}));
    assert_eq!(text["model"], "Pixel 9");
}

#[test]
fn build_numbers_compare_as_numbers() {
    assert!(older("9", "15"));
    assert!(older("1.2", "1.10"));
    assert!(!older("1.2.0", "1.2"));
    assert!(!older("16", "15"));
    assert!(!older("1.0-beta", "2"), "only numbers are compared");
}

#[test]
fn a_folder_hashes_by_its_files_paths_and_contents() {
    let dir = tempfile::tempdir().unwrap();
    let app = runner_app(dir.path());
    let first = hash(&app).unwrap();
    assert_eq!(first.len(), 64);
    std::fs::rename(app.join("Runner"), app.join("Runner2")).unwrap();
    assert_ne!(hash(&app).unwrap(), first, "a renamed file is a change");
    std::fs::write(dir.path().join("f"), b"same").unwrap();
    assert_eq!(hash(&dir.path().join("f")).unwrap(), sha256_of(b"same"));
}
