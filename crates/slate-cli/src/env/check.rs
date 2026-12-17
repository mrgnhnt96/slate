//! `slate env check`: every environment of one or more `slate.toml` files,
//! read and checked without a device, so a mistake is found before a run.

use std::path::{Path, PathBuf};

use super::{Environment, Table};
use crate::builds::{self, Cache};
use crate::config::{self, FILE_NAME, File, Local};
use crate::report::{Code, Exit};

#[derive(Debug, clap::Args)]
pub struct CheckArgs {
    /// The slate.toml files to check, each with the slate.local.toml beside it. The nearest one when left out.
    #[arg(value_name = "FILE")]
    pub files: Vec<PathBuf>,
}

/// What was found: the environments that are fine, what's wrong, and what
/// only warns.
#[derive(Debug, Default)]
struct Report {
    fine: Vec<String>,
    problems: Vec<String>,
    warnings: Vec<String>,
}

pub fn run(args: &CheckArgs) -> Result<Code, Exit> {
    let files = if args.files.is_empty() {
        let here = std::env::current_dir().map_err(|error| Exit::parse(format!("the current folder: {error}")))?;
        let found = config::find_project(&here)
            .ok_or_else(|| Exit::parse(format!("no {FILE_NAME} here or above: name one")))?;
        vec![found]
    } else {
        args.files.clone()
    };
    let cache = Cache::home().map_err(Exit::parse)?;
    let mut report = Report::default();
    for file in &files {
        check(file, &cache, &mut report);
    }
    for warning in &report.warnings {
        eprintln!("slate: warning: {warning}");
    }
    for name in &report.fine {
        println!("✓ {name}");
    }
    for problem in &report.problems {
        println!("✗ {problem}");
    }
    let count = |count: usize, what: &str| format!("{count} {what}{}", if count == 1 { "" } else { "s" });
    println!("{}, {}", count(files.len(), "file"), count(report.problems.len(), "problem"));
    Ok(if report.problems.is_empty() { Code::Pass } else { Code::Parse })
}

/// Adds what's wrong with the environments of the project file at `path`.
fn check(path: &Path, cache: &Cache, report: &mut Report) {
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // A file that doesn't read whole may still have tables that do, and
    // each of theirs is said too.
    let (file, unread) = match File::read(path) {
        Ok(file) => (file, None),
        Err(problem) => match std::fs::read_to_string(path).ok().and_then(|text| toml::from_str::<File>(&text).ok()) {
            Some(file) => (file, Some(problem)),
            None => return report.problems.push(problem),
        },
    };
    let local = match Local::find(dir) {
        Ok(local) => local,
        Err(problem) => {
            report.problems.push(problem);
            None
        }
    };
    if let Some(local) = &local {
        for name in local.env.keys().filter(|name| !file.env.contains_key(*name)) {
            report.problems.push(format!("{}: [env.{name}]: no such environment in {FILE_NAME}", local.path.display()));
        }
    }
    let mut said = Vec::new();
    for (name, table) in &file.env {
        if let Err(problem) = table.check(name) {
            said.push(format!("{}: {problem}", path.display()));
            continue;
        }
        let local = local.as_ref().and_then(|local| Some(Table { path: &local.path, env: local.env.get(name)? }));
        let at = |problem: String| format!("{}: {problem}", path.display());
        match Environment::resolve(name, Table { path, env: table }, local) {
            Ok(env) => match build(&env, cache) {
                Ok(warning) => {
                    report.warnings.extend(warning.map(|warning| format!("env {name}: {warning}")));
                    report.fine.push(format!("{}: env {name}", path.display()));
                }
                Err(problem) => report.problems.push(at(format!("env {name}: {problem}"))),
            },
            Err(problem) => report.problems.push(at(problem)),
        }
    }
    // The file's own problem, unless it's one of the tables' just said.
    if let Some(problem) = unread.filter(|problem| !said.contains(problem)) {
        report.problems.push(problem);
    }
    report.problems.append(&mut said);
}

/// Whether the environment's build is there: its path, or its URL answering.
/// A warning when only the cached copy of a URL would do.
fn build(env: &Environment, cache: &Cache) -> Result<Option<String>, String> {
    let Some(build) = &env.build else {
        return Ok(None);
    };
    let text = build.value.to_string_lossy();
    if builds::is_url(&text) {
        return cache.probe(&text).map_err(|problem| problem.to_string());
    }
    if !build.value.exists() {
        return Err(format!("build {} isn't there: build the app first", build.value.display()));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builds::tests::server;

    fn checked(project: &str, local: Option<&str>) -> Report {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(&path, project).unwrap();
        std::fs::write(dir.path().join("Runner.apk"), "apk").unwrap();
        if let Some(local) = local {
            std::fs::write(dir.path().join(config::LOCAL_NAME), local).unwrap();
        }
        let mut report = Report::default();
        check(&path, &Cache::at(dir.path().join("builds")), &mut report);
        report
    }

    fn env(name: &str, rest: &str) -> String {
        format!("[env.{name}]\ndevice = {{ android = \"s\" }}\napp = \"com.x\"\n{rest}\n")
    }

    #[test]
    fn environments_that_read_and_have_their_builds_pass() {
        let (base, served) = server();
        served.set(b"apk", None);
        let project = env("a", "build = \"Runner.apk\"") + &env("b", &format!("build = \"{base}/app.apk\""));
        let report = checked(&project, None);
        assert_eq!(report.problems, Vec::<String>::new());
        assert_eq!(report.fine.len(), 2);
        assert_eq!(served.gets(), 0, "asked with a HEAD only");
    }

    #[test]
    fn every_environment_s_problem_is_said() {
        let project = env("a", "permissions = { microfone = \"granted\" }")
            + &env("b", "permissions = { camera = \"allowed\" }")
            + &env("c", "build = \"gone.apk\"")
            + &env("d", "provides = [\"fresh-install\"]")
            + &env("e", "build = \"http://example.com/app.apk\"")
            + &env("f", "build = \"http://127.0.0.1:1/app.apk\"")
            + &env("g", "");
        let report = checked(&project, None);
        let said = report.problems.join("\n");
        assert_eq!(report.problems.len(), 6, "{said}");
        for wanted in [
            "microfone",
            "not-asked, granted",
            "isn't there",
            "reinstall = \"if-needed\"",
            "plain http",
            "no cached copy",
        ] {
            assert!(said.contains(wanted), "{wanted}: {said}");
        }
        assert_eq!(report.fine.len(), 1, "g is fine");
    }

    #[test]
    fn the_local_file_is_merged() {
        let project = env("a", "build = \"gone.apk\"");
        let report = checked(&project, Some("[env.a]\nbuild = \"Runner.apk\"\n[env.stray]\napp = \"x\""));
        assert_eq!(report.fine.len(), 1);
        assert_eq!(report.problems.len(), 1);
        assert!(report.problems[0].contains("[env.stray]: no such environment"), "{}", report.problems[0]);
    }

    #[test]
    fn an_unknown_key_is_a_problem() {
        assert!(checked(&env("a", "colour = 1"), None).problems[0].contains("colour"));
    }
}
