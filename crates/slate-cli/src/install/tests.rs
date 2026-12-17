//! Builds made ready for each device, against scripted `plutil`, `xcrun`,
//! `adb`, `bundletool` and `bash`; archives are unpacked for real.

use super::*;

/// Answers each call with the answer of the first key it starts with, an
/// empty success when none; unpacks with the real `ditto` and `tar`, and
/// "converts" an app by copying it to `--out`.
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

    fn called(&self, start: &str) -> Vec<&str> {
        self.calls.iter().map(String::as_str).filter(|call| call.starts_with(start)).collect()
    }
}

impl Tools for Script {
    fn run(&mut self, program: &str, args: &[String], env: &[(String, String)]) -> Result<String, String> {
        let line = format!("{program} {}", args.join(" "));
        self.calls.push(line.clone());
        if program == "ditto" || program == "tar" {
            return crate::connect::System.run(program, args, env);
        }
        if program == "bash" {
            let at = |flag: &str| args.iter().position(|arg| arg == flag).map(|at| PathBuf::from(&args[at + 1]));
            let (app, out) = (at("--app").unwrap(), at("--out").unwrap());
            std::fs::create_dir_all(&out).unwrap();
            return crate::connect::System
                .run("ditto", &[text(&app), text(&out.join(app.file_name().unwrap()))], &[])
                .map(|_| String::new());
        }
        let found = self.answers.iter().find(|(key, _)| line.starts_with(key.as_str()));
        found.map_or(Ok(String::new()), |(_, answer)| answer.clone())
    }

    fn start(&mut self, program: &str, _: &[String], _: &[(String, String)], _: &Path) -> Result<u32, String> {
        panic!("making a build starts nothing: {program}")
    }

    fn stop(&mut self, _: u32) {}
}

/// Runs `program` in `dir`, which must succeed.
fn sh(dir: &Path, program: &str, args: &[&str]) {
    let status = std::process::Command::new(program).args(args).current_dir(dir).status().unwrap();
    assert!(status.success(), "{program} {args:?}");
}

/// An iOS app at `at`: a Flutter one when `flutter`.
fn ios_app(at: &Path, flutter: bool) {
    std::fs::create_dir_all(at.join("Frameworks")).unwrap();
    std::fs::write(at.join("Runner"), b"binary").unwrap();
    if flutter {
        std::fs::create_dir_all(at.join("Frameworks/Flutter.framework")).unwrap();
        std::fs::write(at.join("Frameworks/Flutter.framework/Flutter"), b"engine").unwrap();
    }
}

/// A Mac app at `at`, its executable `demo`.
fn mac_app(at: &Path) {
    std::fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
    std::fs::write(at.join("Contents/MacOS/demo"), b"bin").unwrap();
}

fn vtool(platform: &str) -> String {
    format!("Load command 10\n      cmd LC_BUILD_VERSION\n  cmdsize 32\n platform {platform}\n    minos 15.0\n")
}

fn simulator() -> Device {
    Device::Simulator("AAAA".into())
}

#[test]
fn a_build_s_kind_is_its_name_s() {
    assert_eq!(Kind::of(Path::new("a/b.apk")), Some(Kind::Apk));
    assert_eq!(Kind::of(Path::new("b.AAB")), Some(Kind::Aab));
    assert_eq!(Kind::of(Path::new("b.apks")), Some(Kind::Apks));
    assert_eq!(Kind::of(Path::new("Runner.app")), Some(Kind::App));
    assert_eq!(Kind::of(Path::new("Runner.ipa")), Some(Kind::Ipa));
    assert_eq!(Kind::of(Path::new("b.zip")), Some(Kind::Zip));
    assert_eq!(Kind::of(Path::new("b.tar.gz")), Some(Kind::TarGz));
    assert_eq!(Kind::of(Path::new("b.tgz")), Some(Kind::TarGz));
    assert_eq!(Kind::of(Path::new("b.gz")), None);
    assert_eq!(Kind::of(Path::new("Demo.dmg")), Some(Kind::Dmg));
    assert_eq!(Kind::of(Path::new("demo")), None);
}

#[test]
fn an_archive_is_unpacked_once_by_its_hash_and_the_build_in_it_found() {
    let dir = tempfile::tempdir().unwrap();
    let builds = dir.path().join("builds");
    std::fs::create_dir_all(dir.path().join("out/flutter-apk")).unwrap();
    std::fs::write(dir.path().join("out/flutter-apk/app-release.apk"), b"apk").unwrap();
    std::fs::create_dir_all(dir.path().join("out/__MACOSX")).unwrap();
    std::fs::write(dir.path().join("out/__MACOSX/._app-release.apk"), b"junk").unwrap();
    sh(dir.path(), "tar", &["-czf", "app.tar.gz", "out"]);
    let archive = dir.path().join("app.tar.gz");
    let mut script = Script::default();

    let build = Maker::new(builds.clone(), &mut script).open(&archive, &Device::Android(None)).unwrap();

    let sha256 = crate::env::build::hash(&archive).unwrap();
    assert_eq!(build.sha256, sha256);
    assert_eq!(build.path, builds.join("unpacked").join(&sha256).join("out/flutter-apk/app-release.apk"));
    assert_eq!(build.kind, Kind::Apk);
    assert_eq!(build.given, archive);
    let again = Maker::new(builds.clone(), &mut script).open(&archive, &Device::Android(None)).unwrap();
    assert_eq!(again, build);
    assert_eq!(script.called("tar").len(), 1, "unpacked once: {:?}", script.calls);
    let left: Vec<_> =
        std::fs::read_dir(builds.join("unpacked")).unwrap().flatten().map(|entry| entry.file_name()).collect();
    assert_eq!(left, [std::ffi::OsString::from(&sha256)], "no part folder left over");
}

#[test]
fn an_archive_with_no_build_or_two_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let builds = dir.path().join("builds");
    std::fs::create_dir_all(dir.path().join("two/a")).unwrap();
    std::fs::write(dir.path().join("two/a/one.apk"), b"1").unwrap();
    std::fs::write(dir.path().join("two/a/two.aab"), b"2").unwrap();
    std::fs::create_dir_all(dir.path().join("two/deeper/still")).unwrap();
    std::fs::write(dir.path().join("two/deeper/still/three.apk"), b"3").unwrap();
    sh(&dir.path().join("two"), "ditto", &["-c", "-k", ".", "../two.zip"]);
    let mut script = Script::default();
    let mut maker = Maker::new(builds, &mut script);

    let Err(Problem::Refused(why)) = maker.open(&dir.path().join("two.zip"), &Device::Android(None)) else { panic!() };
    assert!(why.ends_with("has 2 builds in it (one.apk, two.aab): give the one to install"), "{why}");
    let Err(Problem::Refused(why)) = maker.open(&dir.path().join("two.zip"), &simulator()) else { panic!() };
    assert!(why.ends_with("two.zip has no .app or .ipa in it"), "{why}");
}

#[test]
fn a_device_refuses_a_build_it_can_t_take() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["app.apk", "Demo.dmg", "notes.txt"] {
        std::fs::write(dir.path().join(name), b"x").unwrap();
    }
    let mut script = Script::default();
    let mut maker = Maker::new(dir.path().join("builds"), &mut script);
    let refused = |maker: &mut Maker, name: &str, device: &Device| match maker.open(&dir.path().join(name), device) {
        Err(Problem::Refused(why)) => why,
        other => panic!("{other:?}"),
    };
    assert!(
        refused(&mut maker, "app.apk", &simulator())
            .ends_with("isn't one a simulator installs: an .app or .ipa, or a .zip or .tar.gz of one")
    );
    assert!(refused(&mut maker, "Demo.dmg", &Device::Android(None)).contains("isn't one an Android device installs"));
    assert!(refused(&mut maker, "notes.txt", &Device::Mac).contains("isn't one the Mac launches"));
    assert!(refused(&mut maker, "gone.apk", &Device::Android(None)).ends_with("isn't there: build the app first"));
    assert!(script.calls.is_empty());
}

#[test]
fn a_simulator_takes_an_ipa_s_app_as_it_is_when_built_for_the_simulator() {
    let dir = tempfile::tempdir().unwrap();
    ios_app(&dir.path().join("stage/Payload/Runner.app"), true);
    sh(dir.path(), "ditto", &["-c", "-k", "stage", "Runner.ipa"]);
    let mut script = Script::new(&[
        ("plutil -extract CFBundleExecutable", Ok("Runner\n")),
        ("xcrun vtool -show-build", Ok(&vtool("IOSSIMULATOR"))),
    ]);

    let build =
        Maker::new(dir.path().join("builds"), &mut script).open(&dir.path().join("Runner.ipa"), &simulator()).unwrap();

    assert!(build.path.ends_with(".slate/ipa/Payload/Runner.app"), "{}", build.path.display());
    assert!(build.path.join("Runner").is_file());
    assert_eq!((build.kind, build.converted), (Kind::App, false));
    assert!(build.notes.is_empty(), "a Flutter app: {:?}", build.notes);
    assert!(script.called("bash").is_empty());
}

#[test]
fn an_iphone_build_is_converted_for_the_simulator_once() {
    let dir = tempfile::tempdir().unwrap();
    let builds = dir.path().join("builds");
    ios_app(&dir.path().join("Runner.app"), true);
    let mut script = Script::new(&[
        ("plutil -extract CFBundleExecutable", Ok("Runner\n")),
        ("xcrun vtool -show-build", Ok(&vtool("IOS"))),
    ]);

    let build = Maker::new(builds.clone(), &mut script).open(&dir.path().join("Runner.app"), &simulator()).unwrap();

    let sha256 = crate::env::build::hash(&dir.path().join("Runner.app")).unwrap();
    assert_eq!(build.path, builds.join("unpacked").join(&sha256).join(".slate/simulator/Runner.app"));
    assert!(build.converted);
    let script_path = dir.path().join("tools").join(env!("CARGO_PKG_VERSION")).join("ios-sim-release.sh");
    assert_eq!(
        script.called("bash"),
        [format!(
            "bash {} --app {} --out {}",
            script_path.display(),
            dir.path().join("Runner.app").display(),
            builds
                .join("unpacked")
                .join(&sha256)
                .join(".slate")
                .join(format!("simulator.part-{}", std::process::id()))
                .display()
        )]
    );
    assert!(script_path.with_file_name("ios-sim-release/add_dylib.py").is_file(), "its helpers beside it");
    Maker::new(builds, &mut script).open(&dir.path().join("Runner.app"), &simulator()).unwrap();
    assert_eq!(script.called("bash").len(), 1, "converted once");
}

#[test]
fn an_app_that_isn_t_flutter_installs_and_is_told_it_has_no_server() {
    let dir = tempfile::tempdir().unwrap();
    ios_app(&dir.path().join("Plain.app"), false);
    let mut script = Script::new(&[
        ("plutil -extract CFBundleExecutable", Ok("Runner\n")),
        ("xcrun vtool -show-build", Ok(&vtool("IOS"))),
    ]);
    let build =
        Maker::new(dir.path().join("builds"), &mut script).open(&dir.path().join("Plain.app"), &simulator()).unwrap();
    assert!(build.converted);
    assert_eq!(build.notes.len(), 1);
    assert!(build.notes[0].contains("isn't a Flutter app, so it has no slate server"), "{:?}", build.notes);
    let why = refused_install(&build, &simulator(), "Unable to install").to_string();
    assert!(why.contains("Plain.app is built for iPhone; converted for the simulator"), "{why}");
}

#[test]
fn a_mac_build_isn_t_converted_for_the_simulator() {
    let dir = tempfile::tempdir().unwrap();
    ios_app(&dir.path().join("Runner.app"), false);
    let mut script = Script::new(&[
        ("plutil -extract CFBundleExecutable", Ok("Runner\n")),
        ("xcrun vtool -show-build", Ok(&vtool("MACOS"))),
    ]);
    let Err(Problem::Refused(why)) =
        Maker::new(dir.path().join("builds"), &mut script).open(&dir.path().join("Runner.app"), &simulator())
    else {
        panic!()
    };
    assert!(why.ends_with("is built for MACOS, not for iPhone or the simulator"), "{why}");
}

#[test]
fn the_mac_launches_the_executable_of_an_app_in_place_or_unpacked() {
    let dir = tempfile::tempdir().unwrap();
    let builds = dir.path().join("builds");
    mac_app(&dir.path().join("Demo.app"));
    let mut script = Script::new(&[("plutil -extract CFBundleExecutable", Ok("demo\n"))]);

    let build = Maker::new(builds.clone(), &mut script).open(&dir.path().join("Demo.app"), &Device::Mac).unwrap();
    assert_eq!(build.path, dir.path().join("Demo.app/Contents/MacOS/demo"), "in place");

    sh(dir.path(), "ditto", &["-c", "-k", "--keepParent", "Demo.app", "Demo.zip"]);
    let build = Maker::new(builds.clone(), &mut script).open(&dir.path().join("Demo.zip"), &Device::Mac).unwrap();
    let sha256 = crate::env::build::hash(&dir.path().join("Demo.zip")).unwrap();
    assert_eq!(build.path, builds.join("unpacked").join(&sha256).join("Demo.app/Contents/MacOS/demo"));
    assert_eq!(build.sha256, sha256);

    let mut missing = Script::new(&[("plutil -extract CFBundleExecutable", Ok("gone\n"))]);
    let Err(Problem::Refused(why)) = Maker::new(builds, &mut missing).open(&dir.path().join("Demo.app"), &Device::Mac)
    else {
        panic!()
    };
    assert!(why.contains("has no executable"), "{why}");
}

#[test]
fn android_installs_an_apk_with_adb_and_a_bundle_with_bundletool() {
    let dir = tempfile::tempdir().unwrap();
    let builds = dir.path().join("builds");
    for name in ["app.apk", "app.aab", "app.apks"] {
        std::fs::write(dir.path().join(name), name).unwrap();
    }
    let device = Device::Android(Some("emulator-5554".into()));
    let mut script = Script::default();
    let mut maker = Maker::new(builds.clone(), &mut script);
    maker.bundletool = Some(vec!["bundletool".into()]);
    for name in ["app.apk", "app.aab", "app.apks"] {
        let build = maker.open(&dir.path().join(name), &device).unwrap();
        maker.install(&build, &device).unwrap();
    }
    let aab = dir.path().join("app.aab");
    let apks = builds.join("unpacked").join(crate::env::build::hash(&aab).unwrap()).join(".slate/emulator-5554.apks");
    assert_eq!(
        script.calls,
        [
            format!("adb -s emulator-5554 install -r {}", dir.path().join("app.apk").display()),
            format!(
                "bundletool build-apks --bundle={} --output={} --overwrite --connected-device --device-id=emulator-5554",
                aab.display(),
                apks.display()
            ),
            format!("bundletool install-apks --apks={} --device-id=emulator-5554", apks.display()),
            format!(
                "bundletool install-apks --apks={} --device-id=emulator-5554",
                dir.path().join("app.apks").display()
            ),
        ]
    );
}

#[test]
fn a_keystore_s_passwords_go_in_files_not_on_the_command_line() {
    let dir = tempfile::tempdir().unwrap();
    let vars = |set: &'static [(&'static str, &'static str)]| {
        move |name: &str| set.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned())
    };
    assert!(keystore_args(&vars(&[]), dir.path()).unwrap().is_empty(), "bundletool's debug keystore");
    let without_alias = keystore_args(&vars(&[("SLATE_KEYSTORE", "/k.jks")]), dir.path()).unwrap_err();
    assert!(without_alias.contains("SLATE_KEY_ALIAS"), "{without_alias}");
    let args = keystore_args(
        &vars(&[
            ("SLATE_KEYSTORE", "/k.jks"),
            ("SLATE_KEY_ALIAS", "upload"),
            ("SLATE_KEYSTORE_PASS", "s3cret"),
            ("SLATE_KEY_PASS", "k3y"),
        ]),
        dir.path(),
    )
    .unwrap();
    let pass = dir.path().join("SLATE_KEYSTORE_PASS");
    let key = dir.path().join("SLATE_KEY_PASS");
    assert_eq!(
        args,
        [
            "--ks=/k.jks".to_owned(),
            "--ks-key-alias=upload".to_owned(),
            format!("--ks-pass=file:{}", pass.display()),
            format!("--key-pass=file:{}", key.display()),
        ]
    );
    assert!(!args.join(" ").contains("s3cret") && !args.join(" ").contains("k3y"));
    assert_eq!(std::fs::read_to_string(pass).unwrap(), "s3cret");
}

#[test]
fn the_carried_scripts_are_written_once_and_put_back_when_changed() {
    let home = tempfile::tempdir().unwrap();
    let script = carried_tools(home.path()).unwrap();
    assert_eq!(std::fs::read_to_string(&script).unwrap(), CARRIED[0].1);
    std::fs::write(&script, "changed").unwrap();
    carried_tools(home.path()).unwrap();
    assert_eq!(std::fs::read_to_string(&script).unwrap(), CARRIED[0].1);
}

#[test]
fn a_device_is_the_connection_s() {
    let android = Link::Android { serial: Some("emu".into()), package: "com.x".into(), launched: false };
    assert_eq!(Device::of(&android), Device::Android(Some("emu".into())));
    assert_eq!(Device::of(&Link::Mac { app_pid: None }), Device::Mac);
}
