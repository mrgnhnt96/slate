//! Running tests again: `slate drive --watch` (when a file the run read is
//! saved, with the app kept up between runs) and `--failed` (only the tests
//! the last run in the out folder says failed).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::DriveArgs;
use crate::config;
use crate::launch::{Lease, Want, healthy};
use crate::report::{Code, Exit, Run, Status};

/// How often the watched files are looked at, and how long they have to
/// stay as they are after a save before the tests run again.
const POLL: Duration = Duration::from_millis(200);

/// A file's time and size, or none when it isn't there.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// The files a run read, each as it was just before the run read it, so a
/// save while the tests play runs them again.
#[derive(Debug, Default)]
pub struct Watched(BTreeMap<PathBuf, Stamp>);

impl Watched {
    /// The files that decide what `args` runs, those not there yet too:
    /// each steps file, and the slate.toml, slate.local.toml and
    /// global.slate files around them. Imports are noted as they're read.
    fn of(args: &DriveArgs) -> Self {
        let mut watched = Self::default();
        let project = args
            .project
            .config
            .clone()
            .or_else(|| std::env::current_dir().ok().and_then(|here| config::find_project(&here)));
        match &project {
            Some(project) => {
                watched.note(project);
                watched.note(&project.with_file_name("slate.local.toml"));
            }
            None => watched.note(Path::new("slate.local.toml")),
        }
        for test in &args.steps {
            watched.note(test);
            let folder = test.parent().unwrap_or(Path::new(""));
            watched.note(&folder.join(config::FILE_NAME));
            let above = std::path::absolute(test).ok().and_then(|test| config::find_project(test.parent()?));
            if let Some(above) = above {
                watched.note(&above.with_file_name(crate::lang::GLOBAL_FILE));
            }
        }
        watched
    }

    pub fn note(&mut self, path: &Path) {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        self.0.entry(path).or_insert_with_key(|path| stamp(path));
    }

    fn now(&self) -> Vec<Stamp> {
        self.0.keys().map(|path| stamp(path)).collect()
    }

    fn differ(&self, now: &[Stamp]) -> Vec<PathBuf> {
        self.0.iter().zip(now).filter(|((_, before), now)| before != now).map(|((path, _), _)| path.clone()).collect()
    }

    /// Waits for a file to change, then for every file to stay as it is for
    /// a moment, so one save runs the tests once, and gives those changed.
    fn wait(&self) -> Vec<PathBuf> {
        loop {
            std::thread::sleep(POLL);
            let mut now = self.now();
            if self.differ(&now).is_empty() {
                continue;
            }
            loop {
                std::thread::sleep(POLL);
                let next = self.now();
                if next == now {
                    break;
                }
                now = next;
            }
            // An editor that replaces a file may have put it back as it was.
            let changed = self.differ(&now);
            if !changed.is_empty() {
                return changed;
            }
        }
    }
}

/// The app instances a run drives, held for the next one.
pub struct Held {
    pub want: Want,
    pub leases: Vec<Lease>,
}

/// What one run of `slate drive` hands the next.
#[derive(Default)]
pub struct Session {
    pub watched: Watched,
    pub held: Option<Held>,
    /// Tests have played before.
    pub played: bool,
}

impl Session {
    /// The instances held from the last run, when they're still what `want`
    /// asks for, are enough of them and all answer. Lets go of them if not.
    pub fn warm(&mut self, want: &Want, count: usize) -> Option<Held> {
        let held = self.held.take()?;
        let fits = held.want == *want
            && held.leases.len() >= count
            && held.leases.iter().all(|lease| healthy(&lease.record).is_ok());
        fits.then_some(held)
    }
}

/// `slate drive --watch`: runs, then runs again each time a file it read is
/// saved, until it's stopped. A run that can't start says why and waits for
/// the next save.
pub fn watch(args: &DriveArgs) -> Result<Code, Exit> {
    // With no report to read, every run would refuse, so none would write one.
    if args.failed {
        Failed::read(&args.out)?;
    }
    let mut session = Session::default();
    loop {
        session.watched = Watched::of(args);
        if let Err(exit) = crate::run::drive_in(args, None, &mut session) {
            eprintln!("slate: {exit}");
        }
        eprintln!("slate: watching {} files; save one to run again, ctrl-c to stop", session.watched.0.len());
        let changed = session.watched.wait();
        let names: Vec<String> = changed.iter().map(|path| short(path)).collect();
        eprintln!("slate: {} changed; running again", names.join(", "));
    }
}

/// `path` from the current folder when it's in it.
fn short(path: &Path) -> String {
    let here = std::env::current_dir().ok();
    here.and_then(|here| path.strip_prefix(here).ok()).unwrap_or(path).display().to_string()
}

/// The tests the last run in an out folder says failed or couldn't be
/// played.
#[derive(Debug, PartialEq)]
pub struct Failed {
    /// Each test's file and name; a data-driven test's row is in its name.
    tests: BTreeSet<(PathBuf, String)>,
    /// That run's seed, so random rows get the same names again.
    pub seed: Option<u64>,
}

/// One file however it was written on the command line.
fn same_file(file: &str) -> PathBuf {
    std::fs::canonicalize(file).unwrap_or_else(|_| PathBuf::from(file))
}

impl Failed {
    /// Reads `<out>/report.json`.
    pub fn read(out: &Path) -> Result<Self, Exit> {
        let path = out.join("report.json");
        let text = std::fs::read_to_string(&path).map_err(|error| {
            Exit::config(format!("--failed: reading {}: {error}; run the tests into this --out first", path.display()))
        })?;
        let run: Run = serde_json::from_str(&text)
            .map_err(|error| Exit::config(format!("--failed: {} isn't a run's report: {error}", path.display())))?;
        let tests = run
            .tests
            .into_iter()
            .filter(|test| matches!(test.status, Status::Failed | Status::Error))
            .map(|test| (same_file(test.file.as_deref().unwrap_or_default()), test.name))
            .collect();
        Ok(Self { tests, seed: run.seed })
    }

    pub fn is_empty(&self) -> bool {
        self.tests.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tests.len()
    }

    pub fn has(&self, file: &str, name: &str) -> bool {
        self.tests.contains(&(same_file(file), name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::TestReport;

    #[test]
    fn the_failed_and_errored_tests_of_the_last_run_are_read_by_file_and_name() {
        let out = tempfile::tempdir().unwrap();
        assert!(Failed::read(out.path()).unwrap_err().message.contains("run the tests into this --out first"));
        let test = |name: &str, status| {
            let mut test = TestReport::new(name, Some("a.slate".into()));
            test.status = status;
            test
        };
        let tests = vec![
            test("passes", Status::Passed),
            test("as ann", Status::Failed),
            test("as bo", Status::Passed),
            test("quits", Status::Error),
            test("left out", Status::Skipped),
        ];
        let mut run = Run::new(SystemTime::now(), Duration::ZERO, out.path(), tests);
        run.seed = Some(7);
        run.write(out.path()).unwrap();
        let failed = Failed::read(out.path()).unwrap();
        assert_eq!((failed.len(), failed.seed), (2, Some(7)));
        assert!(failed.has("a.slate", "as ann") && failed.has("a.slate", "quits"));
        assert!(!failed.has("a.slate", "as bo") && !failed.has("b.slate", "as ann"));
    }

    #[test]
    fn a_save_is_waited_for_and_told_once() {
        let dir = tempfile::tempdir().unwrap();
        let (kept, saved, made) = (dir.path().join("kept"), dir.path().join("saved"), dir.path().join("made"));
        std::fs::write(&kept, "a").unwrap();
        std::fs::write(&saved, "a").unwrap();
        let mut watched = Watched::default();
        for path in [&kept, &saved, &made] {
            watched.note(path);
        }
        assert!(watched.differ(&watched.now()).is_empty());
        std::fs::write(&saved, "ab").unwrap();
        std::fs::write(&made, "a").unwrap();
        // Noted again, it keeps what it was before the run read it.
        watched.note(&saved);
        assert_eq!(watched.wait(), [made, saved]);
    }
}
