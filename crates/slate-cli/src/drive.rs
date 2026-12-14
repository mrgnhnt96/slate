//! `slate drive -- app`: launch the app hidden with a steps file,
//! wait while it plays them, then save each shot in points, each menu bar
//! record and each accessibility tree, and tell what it played as a test.
//!
//! The app plays the steps itself, so a test here gets no time for each
//! step, no shot after a failure and no recording: those need an app's
//! server (`--to`, or slate.toml's app run as instances).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use slate::protocol::{ENV_OUT, ENV_STEPS};
use slate::steps::{self, Drive, Step};

use crate::report::{Problem, Saved, SavedKind, Status, TestReport, millis};
use crate::run::{Item, Test};
use crate::shoot::{App, launch as launch_app, to_points};
use slate::Size;

/// The app to launch for each test, and how long to give it.
#[derive(Clone, Debug)]
pub struct Launch {
    /// The app and its arguments.
    pub app: Vec<String>,
    pub size: Option<Size>,
    /// Milliseconds from opening the window to the first step.
    pub wait: u64,
    /// Milliseconds the steps get after the wait and their own waits.
    pub timeout: u64,
}

/// Plays a test in the app, saving what its steps save in `dir`.
pub fn play(launch: &Launch, test: &Test, dir: &Path, out: &Path) -> TestReport {
    let started = Instant::now();
    let mut report = test.report();
    let result = drive(launch, test, dir);
    report.duration_ms = millis(started.elapsed());
    match result {
        Ok((drive, saved)) => tell(&mut report, test, drive, saved, out),
        Err(problem) => report.fail(Problem::error(problem), None),
    }
    report
}

/// Puts what the app played and saved into the test's report.
fn tell(report: &mut TestReport, test: &Test, drive: Drive, saved: Vec<AppSaved>, out: &Path) {
    let steps = test.steps();
    // Runner steps never reach here (`run::drive` refuses them without --to),
    // so the app's step numbers are the test's.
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

fn drive(launch: &Launch, test: &Test, out: &Path) -> Result<(Drive, Vec<AppSaved>), String> {
    let steps = &test.steps();
    let reading = |error| format!("reading {}: {error}", test.path.display());
    let folder = std::fs::canonicalize(
        test.path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new(".")),
    )
    .map_err(reading)?;
    // Steps with variables filled in go beside the file, where the app looks
    // for files to drop, and are gone after the test.
    let expanded = match &test.expanded {
        Some(text) => {
            let mut file = tempfile::Builder::new()
                .prefix(".slate-steps-")
                .suffix(".json")
                .tempfile_in(&folder)
                .map_err(|error| format!("writing the steps beside {}: {error}", test.path.display()))?;
            std::io::Write::write_all(&mut file, text.as_bytes())
                .map_err(|error| format!("writing the steps beside {}: {error}", test.path.display()))?;
            Some(file)
        }
        None => None,
    };
    let steps_file = match &expanded {
        Some(file) => file.path().to_owned(),
        None => std::fs::canonicalize(&test.path).map_err(reading)?,
    };
    let dir = tempfile::Builder::new()
        .prefix("slate-drive-")
        .tempdir()
        .map_err(|error| format!("making a folder for the shots: {error}"))?;
    let mut app =
        launch_app(&launch.app, launch.size, launch.wait, &[(ENV_STEPS, &steps_file), (ENV_OUT, dir.path())])?;
    let timeout = Duration::from_millis(launch.wait + launch.timeout) + steps::duration(steps);
    let drive = wait_for_drive(&mut app, dir.path(), timeout)?;
    drop(app);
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
    saved.extend(copy_records(&drive, dir.path(), out)?);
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

/// Waits for the app to write its drive and quit.
fn wait_for_drive(app: &mut App, dir: &Path, timeout: Duration) -> Result<Drive, String> {
    let start = Instant::now();
    loop {
        if let Some(drive) = Drive::read(dir).map_err(|error| format!("reading the drive: {error}"))? {
            return Ok(drive);
        }
        if let Some(status) = app.child.try_wait().map_err(|error| error.to_string())? {
            return Err(format!(
                "{} quit ({status}) without playing the steps; does it call slate::attach on its main window?",
                app.name
            ));
        }
        if start.elapsed() > timeout {
            return Err(format!(
                "{} didn't finish the steps in {:.1}s; does it call slate::attach on its main window?",
                app.name,
                timeout.as_secs_f32()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn an_app_that_quits_without_driving_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App { child: Command::new("true").spawn().unwrap(), name: "true".into() };
        let problem = wait_for_drive(&mut app, dir.path(), Duration::from_secs(10)).unwrap_err();
        assert!(problem.contains("without playing"), "{problem}");
    }

    #[test]
    fn the_drive_is_read_once_the_app_writes_it() {
        let dir = tempfile::tempdir().unwrap();
        Drive { played: 3, ..Default::default() }.write(dir.path()).unwrap();
        let mut app = App { child: Command::new("sleep").arg("30").spawn().unwrap(), name: "sleep".into() };
        let drive = wait_for_drive(&mut app, dir.path(), Duration::from_secs(10)).unwrap();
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
        Launch { app: vec![app.into()], size: None, wait: 0, timeout: 100 }
    }

    #[test]
    fn what_the_app_played_is_told_step_by_step() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        std::fs::write(&path, "[{\"shot\": \"a\"},\n {\"press\": \"gone\"},\n {\"type\": \"b\"}]").unwrap();
        let test = crate::run::read(&path).unwrap();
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
        let test = crate::run::read(&path).unwrap();
        let report = play(&args("/nonexistent/app"), &test, dir.path(), dir.path());
        assert_eq!(report.status, Status::Error);
        assert_eq!(report.failed_step, None);
        assert_eq!(report.steps[0].status, Status::Skipped);
    }
}
