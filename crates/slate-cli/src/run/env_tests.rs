//! A run's `--env`: its record checked before the first test, and the tests
//! its needs skip.

use std::collections::BTreeMap;
use std::path::Path;

use super::flow_tests::test;
use super::*;
use crate::env::{Applied, EnvFile, FreshInstall, Permission, RecordApp, State, Table};
use crate::report::Format;

fn first_launch() -> Environment {
    let table: EnvFile = toml::from_str(
        "device = { simulator = \"iPhone 16\" }\napp = \"com.x\"\npermissions = { camera = \"not-asked\" }\n\
         reinstall = \"if-needed\"\nprovides = [\"fresh-install\"]",
    )
    .unwrap();
    Environment::resolve("first-launch", Table { path: Path::new("/p/slate.toml"), env: &table }, None).unwrap()
}

fn record(env: &Environment) -> Record {
    Record {
        env: env.name.clone(),
        device: env.device.value.clone(),
        model: None,
        app: RecordApp { id: env.app.value.clone(), version: None, build: None },
        build: None,
        written: "2026-12-15T14:02:11Z".into(),
        fresh_install: Some(FreshInstall { installed: "2026-12-15T14:01:40Z".into(), used_by: None }),
        keychain: None,
        permissions: BTreeMap::from([(
            Permission::Camera,
            Applied { wanted: State::NotAsked, state: "not-asked".into(), how: "reinstall".into() },
        )]),
        not_applied: Vec::new(),
    }
}

#[test]
fn an_env_run_is_on_one_connected_device() {
    let env = first_launch();
    let parallel = EnvRun::check(&env, Some(2), Some("sim")).err().unwrap();
    assert_eq!(
        (parallel.code, parallel.message.as_str()),
        (Code::Config, "--env first-launch runs on one device: leave --parallel out")
    );
    let unconnected = EnvRun::check(&env, Some(1), None).err().unwrap();
    assert_eq!(unconnected.code, Code::Config);
    assert!(unconnected.message.contains("slate connect to { simulator = \"iPhone 16\" } and com.x, then give --to"));
}

#[test]
fn a_run_stops_before_the_first_test_when_the_record_is_missing_or_differs() {
    let env = first_launch();
    let missing = EnvRun::with(&env, None, "/h/r.json".into()).err().unwrap();
    assert_eq!(missing.code, Code::Config);
    assert!(missing.message.starts_with("env first-launch: no record of its setup on { simulator = \"iPhone 16\" }"));
    let mut granted = record(&env);
    granted.permissions.get_mut(&Permission::Camera).unwrap().state = "granted".into();
    let differs = EnvRun::with(&env, Some(granted), "/h/r.json".into()).err().unwrap();
    assert_eq!(
        (differs.code, differs.message.as_str()),
        (
            Code::Config,
            "env first-launch: the device isn't as the env says, so no test ran:\n  camera: wanted not-asked, is granted"
        )
    );
    let agrees = EnvRun::with(&env, Some(record(&env)), "/h/r.json".into()).ok().unwrap();
    assert_eq!(
        agrees.provided(),
        Provided {
            env: Some("first-launch".into()),
            provides: vec!["fresh-install".into()],
            fresh: env::Fresh::Unused
        }
    );
}

#[test]
fn the_test_that_ran_on_the_fresh_install_is_written_in_the_record_and_its_copy() {
    let env = first_launch();
    let (home, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let path = env.record_path(home.path());
    record(&env).write(&path).unwrap();
    let run = EnvRun::with(&env, Record::read(&path).unwrap(), path.clone()).ok().unwrap();
    run.use_fresh_install("asks for the camera", out.path()).unwrap();
    for written in [path, out.path().join(env::OUT_NAME)] {
        let used = Record::read(&written).unwrap().unwrap().fresh();
        assert_eq!(used, env::Fresh::UsedBy("asks for the camera".into()), "{}", written.display());
    }
}

#[test]
fn a_skipped_test_says_which_need_is_missing() {
    let test = test("test \"scans\" needs camera-unasked {\n  tap #scan\n}\n");
    assert_eq!(test.needs, ["camera-unasked"]);
    let mut reporter = Reporter::new(Format::Text, Vec::new());
    let report = skipped(&test, "skipped: needs camera-unasked, which env first-launch doesn't provide", &mut reporter);
    assert_eq!(report.status, Status::Skipped);
    let told = String::from_utf8(reporter.into_inner()).unwrap();
    assert!(told.contains("warning: skipped: needs camera-unasked, which env first-launch doesn't provide"), "{told}");
}
