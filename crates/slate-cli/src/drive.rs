//! `slate drive -- app`: launch the app hidden, and play each test over the
//! server the app serves (`docs/protocol.md`), as with `--to`.
//!
//! The app gets the steps file too (`SLATE_STEPS`). A build that doesn't
//! serve, such as a release build, plays the steps itself and writes what it
//! played; then each shot is saved in points, each menu bar record and
//! accessibility tree copied out, and what it played told as a test. That
//! way gets no time for each step, no shot after a failure and no recording.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use slate::Size;
use slate::protocol::{ENV_OUT, ENV_STEPS};
use slate::steps::{self, Drive, Step};
use slate::wire::{ENV_PORT, ENV_TOKEN};

use crate::client::{Client, Failure};
use crate::report::{Problem, Reporter, Saved, SavedKind, Status, TestReport, millis};
use crate::run::{Around, Item, Options, Shots, Span, Test};
use crate::shoot::{App, launch as launch_app, to_points};

/// The app to launch for each test, and how long to give it.
#[derive(Clone, Debug)]
pub struct Launch {
    /// The app and its arguments.
    pub app: Vec<String>,
    pub size: Option<Size>,
    /// The time and look, as the launch's environment (`Look::env`).
    pub look: Vec<(String, String)>,
    /// Milliseconds from opening the window to the first step.
    pub wait: u64,
    /// Milliseconds the steps get after the wait and their own waits.
    pub timeout: u64,
}

/// Plays a test in an app it launches, saving what its steps save in `dir`.
pub fn play<W: Write>(
    launch: &Launch,
    test: &Test,
    dir: &Path,
    out: &Path,
    options: &Options,
    reporter: &mut Reporter<'_, W>,
) -> TestReport {
    let started = Instant::now();
    let launched = launch_test(launch, test);
    if let Ok(Launched::Serving(client, app)) = launched {
        // The app draws while it loads; the steps start once that's done.
        std::thread::sleep(Duration::from_millis(launch.wait));
        let report =
            crate::run::play(&client, test, dir, out, options, reporter, &mut Around::alone(&mut || Span::Run));
        drop(app);
        return report;
    }
    let mut report = test.report();
    reporter.test_start(&report);
    let result = launched.and_then(|launched| match launched {
        Launched::Serving(..) => unreachable!("played above"),
        // The app plays only the steps it does itself; record, compare,
        // value lines and before and after blocks are slate's, over a server.
        Launched::Played(..) if test.records() || test.compares() || !test.hooks.is_empty() => Err(format!(
            "{}: its {} need the app's server, and {} didn't serve",
            test.file,
            if !test.hooks.is_empty() {
                "before and after blocks"
            } else if test.has_flow() {
                "calls and blocks (if, for, retry, timeout, on error, precondition)"
            } else if test.has_values() {
                "value lines (let, and the lines that use values)"
            } else {
                "record and compare steps"
            },
            launch.app[0]
        )),
        Launched::Played(drive, from) => {
            report.warnings.extend(fallback_warnings(test, options));
            collect(drive, from.path(), dir)
        }
    });
    report.duration_ms = millis(started.elapsed());
    match result {
        Ok((drive, saved)) => tell(&mut report, test, drive, saved, out),
        Err(problem) => report.fail(Problem::error(problem), None),
    }
    for step in &report.steps {
        reporter.step(&test.name, step);
    }
    reporter.test_end(&report);
    report
}

/// The app, launched: serving, or done playing the steps file itself into
/// the folder it gives.
enum Launched {
    Serving(Client, App),
    Played(Drive, tempfile::TempDir),
}

/// Launches the app with the steps file and, when the test can go over a
/// server, a token and a port, then waits for it to serve or to finish the
/// steps on its own.
fn launch_test(launch: &Launch, test: &Test) -> Result<Launched, String> {
    let reading = |error| format!("reading {}: {error}", test.path.display());
    let folder = std::fs::canonicalize(
        test.path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new(".")),
    )
    .map_err(reading)?;
    // Steps with variables filled in go beside the file, where the app looks
    // for files to drop, and are gone once the app has played or served.
    let expanded = match &test.expanded {
        Some(text) => {
            let mut file = tempfile::Builder::new()
                .prefix(".slate-steps-")
                .suffix(".json")
                .tempfile_in(&folder)
                .map_err(|error| format!("writing the steps beside {}: {error}", test.path.display()))?;
            file.write_all(text.as_bytes())
                .map_err(|error| format!("writing the steps beside {}: {error}", test.path.display()))?;
            Some(file)
        }
        None => None,
    };
    let steps_file = match &expanded {
        Some(file) => file.path().to_owned(),
        None => std::fs::canonicalize(&test.path).map_err(reading)?,
    };
    let from = tempfile::Builder::new()
        .prefix("slate-drive-")
        .tempdir()
        .map_err(|error| format!("making a folder for the shots: {error}"))?;
    // A test with a selector the server can't take as a ref plays in the app.
    let link = match crate::run::server_ready(test) {
        Ok(()) => Some((crate::connect::new_token()?, crate::connect::free_port()?.to_string())),
        Err(_) => None,
    };
    let mut env: Vec<(&str, &Path)> = vec![(ENV_STEPS, &steps_file), (ENV_OUT, from.path())];
    if let Some((token, port)) = &link {
        env.extend([(ENV_TOKEN, Path::new(token)), (ENV_PORT, Path::new(port))]);
    }
    env.extend(launch.look.iter().map(|(name, value)| (name.as_str(), Path::new(value))));
    let mut app = launch_app(&launch.app, launch.size, launch.wait, &env)?;
    let client = link.map(|(token, port)| Client::new(port.parse().expect("a port"), &token));
    let timeout = Duration::from_millis(launch.wait + launch.timeout) + steps::duration(&test.steps());
    Ok(match wait_for_app(&mut app, client.as_ref(), from.path(), timeout)? {
        Answer::Serving => Launched::Serving(client.expect("only a client is answered"), app),
        Answer::Played(drive) => Launched::Played(drive, from),
    })
}

/// What a launched app did first.
#[derive(Debug)]
enum Answer {
    /// Its server answered `GET /info`.
    Serving,
    /// It played the steps file and wrote what it played.
    Played(Drive),
}

/// Waits for the app's server to answer, or, from a build that doesn't
/// serve, for the app to write its drive.
fn wait_for_app(app: &mut App, client: Option<&Client>, dir: &Path, timeout: Duration) -> Result<Answer, String> {
    let start = Instant::now();
    loop {
        if let Some(client) = client {
            match client.info() {
                Ok(info) if info.protocol == slate::wire::PROTOCOL => return Ok(Answer::Serving),
                Ok(info) => {
                    return Err(format!(
                        "{} speaks protocol {}; this slate knows protocol {}",
                        info.server,
                        info.protocol,
                        slate::wire::PROTOCOL
                    ));
                }
                // Nothing on the port yet, or another app that took it first.
                Err(Failure::Unreachable(_) | Failure::Server { .. }) => {}
            }
        }
        if let Some(drive) = Drive::read(dir).map_err(|error| format!("reading the drive: {error}"))? {
            return Ok(Answer::Played(drive));
        }
        if let Some(status) = app.child.try_wait().map_err(|error| error.to_string())? {
            return Err(format!(
                "{} quit ({status}) without playing the steps; does it call slate::attach on its main window?",
                app.name
            ));
        }
        if start.elapsed() > timeout {
            return Err(format!(
                "{} didn't serve or finish the steps in {:.1}s; does it call slate::attach on its main window?",
                app.name,
                timeout.as_secs_f32()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What a test that played in the app itself misses, for its warnings.
fn fallback_warnings(test: &Test, options: &Options) -> Vec<String> {
    let why = match crate::run::server_ready(test) {
        Err(problem) => problem,
        Ok(()) => "the app didn't serve (a release build, or one with an older slate)".to_owned(),
    };
    let mut missed = Vec::new();
    if options.debug.is_some() {
        missed.push("breakpoints");
    }
    if options.walk.is_some() {
        missed.push("the doctor's look at its screens");
    }
    if options.record {
        missed.push("recording");
    }
    if options.shots == Shots::Every {
        missed.push("its end shot");
    }
    let mut warnings = vec![format!("played in the app, without step times or a shot after a failure: {why}")];
    if !missed.is_empty() {
        let need = if missed.len() == 1 { "it needs" } else { "they need" };
        warnings.push(format!("no {}: {need} the app's server", missed.join(" or ")));
    }
    let off = options.settle.is_none() || test.lines.iter().any(|line| matches!(line.item, Item::Settle(false)));
    if off {
        warnings.push(
            "waited for the app to be idle after each step that acts all the same: settle off needs the app's server"
                .into(),
        );
    }
    warnings
}

/// Puts what the app played and saved into the test's report.
fn tell(report: &mut TestReport, test: &Test, drive: Drive, saved: Vec<AppSaved>, out: &Path) {
    let steps = test.steps();
    // The app played the steps file, which has no runner steps, so its step
    // numbers count the test's steps only.
    for step in report.steps.iter_mut().take(drive.played) {
        step.status = Status::Passed;
    }
    for (kind, name, path) in saved {
        let step = test.lines.iter().position(|line| match &line.item {
            Item::Step(Step::Shot(named) | Step::Menus(named) | Step::Tree(named)) => *named == name,
            _ => false,
        });
        let saved = Saved::new(kind, out, &path);
        match step.and_then(|index| report.steps.get_mut(index)) {
            Some(step) => step.saved.push(saved),
            None => report.saved.push(saved),
        }
    }
    if let Some(error) = drive.error {
        let prefix = steps.get(drive.played).map(|step| format!("step {} ({}): ", drive.played + 1, step.describe()));
        match prefix.as_deref().and_then(|prefix| error.strip_prefix(prefix)) {
            Some(said) => {
                let problem = Problem::failure(said).of_step(&steps[drive.played]);
                let step = &mut report.steps[drive.played];
                step.status = Status::Failed;
                step.problem = Some(problem.clone());
                report.fail(problem, Some(drive.played + 1));
            }
            // Not a step's problem: the app couldn't read the steps or save.
            None => report.fail(Problem::error(error), None),
        }
    }
}

/// What the app saved: its kind, the name from the steps and the file.
type AppSaved = (SavedKind, String, PathBuf);

/// Saves each shot the app took into `out` in points, and copies out each
/// menu bar record and tree, from the folder `from` it saved them in.
fn collect(drive: Drive, from: &Path, out: &Path) -> Result<(Drive, Vec<AppSaved>), String> {
    std::fs::create_dir_all(out).map_err(|error| format!("making {}: {error}", out.display()))?;
    let mut saved = Vec::new();
    for shot in &drive.shots {
        let Some(image) = &shot.shot.image else {
            continue;
        };
        let image = image::open(image).map_err(|error| format!("reading {}: {error}", image.display()))?;
        let image = to_points(image.into_rgba8(), shot.shot.points());
        let path = out.join(format!("{}.png", shot.name));
        image
            .save_with_format(&path, image::ImageFormat::Png)
            .map_err(|error| format!("writing {}: {error}", path.display()))?;
        saved.push((SavedKind::Shot, shot.name.clone(), path));
    }
    saved.extend(copy_records(&drive, from, out)?);
    Ok((drive, saved))
}

/// Copies each menu bar record and accessibility tree the app saved into
/// `out`.
fn copy_records(drive: &Drive, from: &Path, out: &Path) -> Result<Vec<AppSaved>, String> {
    let mut copied = Vec::new();
    let records = drive.menus.iter().map(|name| (SavedKind::Menus, name));
    for (kind, name) in records.chain(drive.trees.iter().map(|name| (SavedKind::Tree, name))) {
        let file = format!("{name}.json");
        let path = out.join(&file);
        std::fs::copy(from.join(&file), &path).map_err(|error| format!("copying {file}: {error}"))?;
        copied.push((kind, name.clone(), path));
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Reply};
    use crate::record::Encoding;
    use std::process::Command;

    #[test]
    fn an_app_that_quits_without_driving_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App { child: Command::new("true").spawn().unwrap(), name: "true".into() };
        let problem = wait_for_app(&mut app, None, dir.path(), Duration::from_secs(10)).unwrap_err();
        assert!(problem.contains("without playing"), "{problem}");
    }

    #[test]
    fn an_app_that_serves_is_driven_over_its_server() {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::start(|_| Reply::json(200, crate::fake::info(&["press"])));
        let mut app = App { child: Command::new("sleep").arg("30").spawn().unwrap(), name: "sleep".into() };
        let client = Client::new(fake.port, "t");
        let answer = wait_for_app(&mut app, Some(&client), dir.path(), Duration::from_secs(10)).unwrap();
        assert!(matches!(answer, Answer::Serving), "{answer:?}");
    }

    #[test]
    fn another_app_on_the_port_is_passed_over_for_the_drive() {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::start(|_| Reply::error(401, "unauthorized", "the token is missing or wrong"));
        Drive { played: 2, ..Default::default() }.write(dir.path()).unwrap();
        let mut app = App { child: Command::new("sleep").arg("30").spawn().unwrap(), name: "sleep".into() };
        let client = Client::new(fake.port, "t");
        let answer = wait_for_app(&mut app, Some(&client), dir.path(), Duration::from_secs(10)).unwrap();
        assert!(matches!(answer, Answer::Played(Drive { played: 2, .. })), "{answer:?}");
    }

    #[test]
    fn a_test_played_in_the_app_says_what_it_missed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        std::fs::write(&path, r#"[{"type": "a"}]"#).unwrap();
        let test = crate::run::read(&path).unwrap().remove(0);
        let options = Options {
            shots: Shots::Every,
            record: true,
            encoding: Encoding::Gif,
            ffmpeg: None,
            update_baselines: false,
            debug: None,
            walk: None,
            seed: 0,
            secrets: Vec::new(),
            settle: None,
        };
        let warnings = fallback_warnings(&test, &options);
        assert!(warnings[0].contains("the app didn't serve"), "{warnings:?}");
        assert_eq!(warnings[1], "no recording or its end shot: they need the app's server");
    }

    #[test]
    fn the_drive_is_read_once_the_app_writes_it() {
        let dir = tempfile::tempdir().unwrap();
        Drive { played: 3, ..Default::default() }.write(dir.path()).unwrap();
        let mut app = App { child: Command::new("sleep").arg("30").spawn().unwrap(), name: "sleep".into() };
        let Answer::Played(drive) = wait_for_app(&mut app, None, dir.path(), Duration::from_secs(10)).unwrap() else {
            panic!("the drive was there")
        };
        assert_eq!(drive.played, 3);
    }

    #[test]
    fn menu_bar_records_and_trees_are_copied_out_by_name() {
        let from = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        std::fs::write(from.path().join("menu-bar.json"), "[]").unwrap();
        std::fs::write(from.path().join("start.json"), r#"{"nodes": []}"#).unwrap();
        let drive =
            Drive { played: 2, menus: vec!["menu-bar".into()], trees: vec!["start".into()], ..Default::default() };
        let copied = copy_records(&drive, from.path(), out.path()).unwrap();
        assert_eq!(
            copied,
            vec![
                (SavedKind::Menus, "menu-bar".into(), out.path().join("menu-bar.json")),
                (SavedKind::Tree, "start".into(), out.path().join("start.json"))
            ]
        );
        assert_eq!(std::fs::read_to_string(&copied[0].2).unwrap(), "[]");
        assert_eq!(std::fs::read_to_string(&copied[1].2).unwrap(), r#"{"nodes": []}"#);
        let missing = Drive { trees: vec!["gone".into()], ..drive };
        assert!(copy_records(&missing, from.path(), out.path()).unwrap_err().contains("gone.json"));
    }

    fn args(app: &str) -> Launch {
        Launch { app: vec![app.into()], size: None, look: Vec::new(), wait: 0, timeout: 100 }
    }

    #[test]
    fn what_the_app_played_is_told_step_by_step() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        std::fs::write(&path, "[{\"shot\": \"a\"},\n {\"press\": \"gone\"},\n {\"type\": \"b\"}]").unwrap();
        let test = crate::run::read(&path).unwrap().remove(0);
        let mut report = test.report();
        let drive = Drive {
            played: 1,
            error: Some("step 2 (press \"gone\"): expected a node, got none".into()),
            ..Default::default()
        };
        let saved = vec![(SavedKind::Shot, "a".to_owned(), dir.path().join("a.png"))];
        tell(&mut report, &test, drive, saved, dir.path());
        let statuses: Vec<Status> = report.steps.iter().map(|step| step.status).collect();
        assert_eq!(statuses, [Status::Passed, Status::Failed, Status::Skipped]);
        assert_eq!(report.steps[0].saved, [Saved { kind: SavedKind::Shot, path: "a.png".into() }]);
        assert_eq!(report.status, Status::Failed);
        let problem = report.problem.clone().unwrap();
        assert_eq!(problem.message, "expected a node, got none");
        assert_eq!((problem.expected.as_deref(), problem.actual.as_deref()), (Some("a node"), Some("none")));
        assert_eq!(report.place().unwrap(), format!("{}:2, step 2 (press \"gone\")", path.display()));

        let mut report = test.report();
        let drive = Drive { error: Some("making /x: denied".into()), ..Default::default() };
        tell(&mut report, &test, drive, vec![], dir.path());
        assert_eq!((report.status, report.failed_step), (Status::Error, None));
    }

    #[test]
    fn an_app_that_does_not_launch_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        std::fs::write(&path, r#"[{"type": "a"}]"#).unwrap();
        let test = crate::run::read(&path).unwrap().remove(0);
        let options = Options {
            shots: Shots::Failure,
            record: false,
            encoding: Encoding::Gif,
            ffmpeg: None,
            update_baselines: false,
            debug: None,
            walk: None,
            seed: 0,
            secrets: Vec::new(),
            settle: None,
        };
        let mut reporter = Reporter::new(crate::report::Format::Text, Vec::new());
        let report = play(&args("/nonexistent/app"), &test, dir.path(), dir.path(), &options, &mut reporter);
        assert_eq!(report.status, Status::Error);
        assert_eq!(report.failed_step, None);
        assert_eq!(report.steps[0].status, Status::Skipped);
    }
}
