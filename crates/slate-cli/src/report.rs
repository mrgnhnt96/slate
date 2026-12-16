//! What a run did, and the ways `slate` tells it: text (the default),
//! verbose text, JSON, ndjson and JUnit XML on stdout, and a run folder with
//! `report.html`, `report.json` and `junit.xml`.
//!
//! A run is tests, each a list of steps. A step that fails is either a test
//! failure (the app isn't as the test says: no node, a wait that ran out, an
//! expect that wasn't met) or an infrastructure error (the app couldn't be
//! reached, launched or asked, a file couldn't be written). They're counted
//! apart, and the exit code says which happened ([`Code`]).

use std::fmt;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use slate::steps::Step;
use slate::test_lang::{Name, NameKind};

use crate::client::Failure;

/// The exit codes, in `slate --help` and the README.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Code {
    /// Everything passed.
    Pass = 0,
    /// A test failed: the app isn't as a step said.
    Failed = 1,
    /// A steps or test file doesn't read, or a command line doesn't.
    Parse = 2,
    /// Slate couldn't launch, reach or ask the app, or save what it took.
    Connect = 3,
    /// The options don't go together, or a config isn't right.
    Config = 4,
}

/// Why a command stopped, and the exit code that says so.
#[derive(Clone, Debug, PartialEq)]
pub struct Exit {
    pub code: Code,
    pub message: String,
}

impl Exit {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    pub fn parse(message: impl Into<String>) -> Self {
        Self::new(Code::Parse, message)
    }

    pub fn connect(message: impl Into<String>) -> Self {
        Self::new(Code::Connect, message)
    }

    pub fn config(message: impl Into<String>) -> Self {
        Self::new(Code::Config, message)
    }
}

/// A test failure exits 1; an error playing a step exits 3.
impl From<Problem> for Exit {
    fn from(problem: Problem) -> Self {
        let code = match problem.kind {
            Kind::Failure => Code::Failed,
            Kind::Error => Code::Connect,
        };
        Self::new(code, problem.message)
    }
}

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// How a test or a step ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Passed,
    /// A test failure: the app isn't as the step said.
    Failed,
    /// An infrastructure error: the step couldn't be played.
    Error,
    /// Not played, because a step before it failed.
    Skipped,
}

impl Status {
    fn mark(self) -> &'static str {
        match self {
            Status::Passed => "✓",
            Status::Failed => "✗",
            Status::Error => "!",
            Status::Skipped => "-",
        }
    }
}

/// Which of the two ways a step can go wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The app isn't as the step said.
    Failure,
    /// The step couldn't be played.
    Error,
}

/// What went wrong, with what was expected and what was there when the
/// message says (`expected 3 rows, got 2`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Problem {
    pub kind: Kind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
}

impl Problem {
    /// Passes its text through `redact`.
    pub fn redact(&mut self, redact: Redact) {
        self.message = redact(&self.message);
        for value in [&mut self.expected, &mut self.actual].into_iter().flatten() {
            *value = redact(value);
        }
    }

    /// A test failure. Its expected and actual values are read from the
    /// message when it has them (see [`expected_actual`]).
    pub fn failure(message: impl Into<String>) -> Self {
        let message = message.into();
        let (expected, actual) = expected_actual(&message).unzip();
        Self { kind: Kind::Failure, message, expected, actual }
    }

    /// A failure of a step that checks a node (`expect`, or `until` with a
    /// condition) expected the check and got what the step saw. Other
    /// problems stay as they are.
    pub fn of_step(self, step: &Step) -> Self {
        let check = match step {
            Step::Expect(check) => check.clone(),
            Step::Until(until) if until.condition != slate::check::Condition::Exists => until.check(),
            _ => return self,
        };
        if self.kind != Kind::Failure || self.expected.is_some() {
            return self;
        }
        Self { expected: Some(check.describe()), actual: Some(self.message.clone()), ..self }
    }

    /// An infrastructure error.
    pub fn error(message: impl Into<String>) -> Self {
        Self { kind: Kind::Error, message: message.into(), expected: None, actual: None }
    }

    pub fn status(&self) -> Status {
        match self.kind {
            Kind::Failure => Status::Failed,
            Kind::Error => Status::Error,
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// A selector that picks nothing or too much, and anything else a step
/// says about the app, is the app not being as the test said.
impl From<String> for Problem {
    fn from(message: String) -> Self {
        Self::failure(message)
    }
}

/// The server's error codes that say the app isn't as the step said
/// (`docs/protocol.md#errors`) are test failures; the rest, and no answer at
/// all, are infrastructure errors.
impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        const FAILURES: [&str; 8] =
            ["no_node", "timeout", "ambiguous", "stale", "no_action", "disabled", "out_of_view", "failed"];
        match failure.code() {
            Some(code) if FAILURES.contains(&code) => Self::failure(failure.to_string()),
            _ => Self::error(failure.to_string()),
        }
    }
}

/// The expected and actual values in a message that says them as
/// `expected <x>, got <y>`, `expected <x> but got <y>` or `expected <x>, but
/// was <y>`: what an expect or a wait that ran out says.
pub fn expected_actual(message: &str) -> Option<(String, String)> {
    let start = message.find("expected ")? + "expected ".len();
    let rest = &message[start..];
    let separators = [", but got ", " but got ", ", got ", "; got ", ", but was ", " but was ", ", found ", "; found "];
    let (at, separator) =
        separators.iter().filter_map(|separator| rest.find(separator).map(|at| (at, *separator))).min()?;
    let expected = rest[..at].trim();
    let actual = rest[at + separator.len()..].trim().trim_end_matches('.');
    (!expected.is_empty() && !actual.is_empty()).then(|| (expected.to_owned(), actual.to_owned()))
}

/// A file a step or a test saved, by its path from the run folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub kind: SavedKind,
    /// From the run folder, with `/` between folders.
    pub path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedKind {
    /// A `shot` step's PNG, or a shot Slate took on a failure or after the test.
    Shot,
    /// A `tree` step's accessibility tree.
    Tree,
    /// A `menus` step's menu bar.
    Menus,
    /// A recording, GIF or MP4.
    Video,
    /// A file a `save` line wrote: JSON, CSV or text.
    Data,
}

impl Saved {
    pub fn new(kind: SavedKind, out: &Path, path: &Path) -> Self {
        let relative = path.strip_prefix(out).unwrap_or(path);
        let path = relative.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        Self { kind, path }
    }
}

/// What an acting step did to a node: changed its states, brought it into
/// the tree or took it out (`docs/visible-state.md#the-run-report`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeChange {
    /// `#row-3`, or `Button "Send"` without an id.
    pub node: String,
    pub change: ChangeKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<StateChange>,
    /// The node's area before and after the step, PNGs by their paths from
    /// the run folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    State,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StateChange {
    pub state: String,
    pub from: bool,
    pub to: bool,
    /// The step of the state check that failed on this change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_step: Option<usize>,
}

/// One step of a test, played or not.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepReport {
    /// Counting from 1 in the test.
    pub index: usize,
    /// How the step reads: `press "send"`.
    pub step: String,
    /// The line of the file it's on, counting from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// The file `line` is in, when that's one the test's file imports: a
    /// step of a function from there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub status: Status,
    /// How long it took, when Slate timed it, its settle included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// How long of that the app was given to be idle after it, when it acted
    /// and Slate waited for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved: Vec<Saved>,
    /// The functions it was called through and the screens and aliases it
    /// named, outermost first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolved: Vec<Name>,
    /// What the step changed in the tree, when it acts and the test checks a
    /// state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<NodeChange>,
}

impl StepReport {
    pub fn new(index: usize, step: impl Into<String>, line: Option<usize>, status: Status) -> Self {
        Self {
            index,
            step: step.into(),
            line,
            file: None,
            status,
            duration_ms: None,
            settle_ms: None,
            problem: None,
            saved: Vec::new(),
            resolved: Vec::new(),
            changes: Vec::new(),
        }
    }

    /// Passes its text through `redact`: a step can type a secret.
    pub fn redact(&mut self, redact: Redact) {
        self.step = redact(&self.step);
        for name in &mut self.resolved {
            name.selector = name.selector.as_deref().map(redact);
        }
        if let Some(problem) = &mut self.problem {
            problem.redact(redact);
        }
        for change in &mut self.changes {
            change.node = redact(&change.node);
        }
    }
}

/// One test: a steps file, or a test in a test file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TestReport {
    pub name: String,
    /// The file it's in, as given on the command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// A data-driven test's name as written, `${…}` and all: the same for
    /// each of its rows, so a reader can put them together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    pub status: Status,
    pub duration_ms: u64,
    /// How long of that its steps waited for the app to be idle after them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub settle_ms: u64,
    /// The app it ran against, as `GET /info` describes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    pub steps: Vec<StepReport>,
    /// What stopped the test: the failed step's problem, or one from before
    /// or after the steps (the app didn't launch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    /// The step the problem is in, counting from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_step: Option<usize>,
    /// What Slate saved for the test as a whole: the shot on a failure or
    /// after it, its recording.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved: Vec<Saved>,
    /// Things that went wrong without failing the test, such as a recording
    /// that couldn't be encoded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl TestReport {
    pub fn new(name: impl Into<String>, file: Option<String>) -> Self {
        Self {
            name: name.into(),
            file,
            template: None,
            status: Status::Passed,
            duration_ms: 0,
            settle_ms: 0,
            app: None,
            steps: Vec::new(),
            problem: None,
            failed_step: None,
            saved: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// Passes its text through `redact`, steps and all.
    pub fn redact(&mut self, redact: Redact) {
        for step in &mut self.steps {
            step.redact(redact);
        }
        if let Some(problem) = &mut self.problem {
            problem.redact(redact);
        }
        for warning in &mut self.warnings {
            *warning = redact(warning);
        }
    }

    /// Stops the test with a problem in step `step` (or outside the steps).
    pub fn fail(&mut self, problem: Problem, step: Option<usize>) {
        self.status = problem.status();
        self.problem = Some(problem);
        self.failed_step = step;
    }

    /// Where its first problem is, for messages: `checkout.json:12, step 4 (press "pay")`.
    pub fn place(&self) -> Option<String> {
        let step = self.steps.iter().find(|step| Some(step.index) == self.failed_step)?;
        let at = match (step.file.as_ref().or(self.file.as_ref()), step.line) {
            (Some(file), Some(line)) => format!("{file}:{line}, "),
            _ => String::new(),
        };
        Some(format!("{at}step {} ({})", step.index, step.step))
    }
}

/// How many tests ended each way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub tests: usize,
    pub passed: usize,
    /// Test failures.
    pub failed: usize,
    /// Infrastructure errors, counted apart from failures.
    pub errors: usize,
    pub skipped: usize,
}

impl Summary {
    pub fn of(tests: &[TestReport]) -> Self {
        let count = |status| tests.iter().filter(|test| test.status == status).count();
        Self {
            tests: tests.len(),
            passed: count(Status::Passed),
            failed: count(Status::Failed),
            errors: count(Status::Error),
            skipped: count(Status::Skipped),
        }
    }

    /// The exit code: an infrastructure error says more than a failure, as
    /// the tests after it may not have run as written.
    pub fn code(&self) -> Code {
        if self.errors > 0 {
            Code::Connect
        } else if self.failed > 0 {
            Code::Failed
        } else {
            Code::Pass
        }
    }

    /// `2 passed, 1 failed, 1 error`: passed always, the rest when there are any.
    pub fn describe(&self) -> String {
        // Passed always shows; the rest only when there are any.
        let counts = [
            (self.failed, "failed"),
            (self.errors, if self.errors == 1 { "error" } else { "errors" }),
            (self.skipped, "skipped"),
        ];
        let mut text = format!("{} passed", self.passed);
        for (count, what) in counts.into_iter().filter(|(count, _)| *count > 0) {
            text.push_str(&format!(", {count} {what}"));
        }
        text
    }
}

/// A whole run, as `report.json` holds it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    /// `slate 0.1.0`.
    pub slate: String,
    /// When it started, in UTC: `2026-12-14T19:27:00Z`.
    pub started: String,
    pub duration_ms: u64,
    /// How long its tests' steps waited for the app to be idle after them,
    /// all told: more than `duration_ms` when tests play side by side.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub settle_ms: u64,
    /// The run folder.
    pub out: String,
    pub summary: Summary,
    /// What the run's random picks started from: `--seed` plays them again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    pub tests: Vec<TestReport>,
}

impl Run {
    pub fn new(started: SystemTime, duration: Duration, out: &Path, tests: Vec<TestReport>) -> Self {
        Self {
            slate: format!("slate {}", env!("CARGO_PKG_VERSION")),
            started: utc(started),
            duration_ms: millis(duration),
            settle_ms: tests.iter().map(|test| test.settle_ms).sum(),
            out: out.display().to_string(),
            summary: Summary::of(&tests),
            seed: None,
            tests,
        }
    }

    /// Writes `report.json`, `junit.xml` and `report.html` into the run
    /// folder, and gives the HTML's path.
    pub fn write(&self, out: &Path) -> Result<std::path::PathBuf, String> {
        let write = |name: &str, text: String| {
            let path = out.join(name);
            std::fs::write(&path, text).map_err(|error| format!("writing {}: {error}", path.display()))?;
            Ok::<_, String>(path)
        };
        write("report.json", serde_json::to_string_pretty(self).map_err(|error| error.to_string())? + "\n")?;
        write("junit.xml", junit(self))?;
        write("report.html", html(self))
    }
}

fn is_zero(ms: &u64) -> bool {
    *ms == 0
}

/// ` (1.20s)`, or ` (1.20s, 300ms settling)` for a step or test that waited
/// for the app to be idle.
fn took(ms: u64, settle_ms: Option<u64>) -> String {
    match settle_ms.filter(|settle| *settle > 0) {
        Some(settle) => format!(" ({}, {} settling)", seconds(ms), seconds(settle)),
        None => format!(" ({})", seconds(ms)),
    }
}

pub fn millis(duration: Duration) -> u64 {
    duration.as_millis().try_into().unwrap_or(u64::MAX)
}

/// `2026-12-14T19:27:00Z`.
pub fn utc(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Howard Hinnant's days-to-civil.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// `1.23s` or `340ms`.
pub fn seconds(ms: u64) -> String {
    if ms < 1000 { format!("{ms}ms") } else { format!("{:.2}s", ms as f64 / 1000.) }
}

/// How the run is told on stdout, `--format`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    /// A line a test, the problem under each that failed, and a summary.
    #[default]
    Text,
    /// Every step with its time and line, and every file saved.
    Verbose,
    /// The whole run as one JSON object at the end, as report.json holds it.
    Json,
    /// One JSON object a line as the run goes: run, test, step, test_end, run_end.
    Ndjson,
    /// JUnit XML at the end, as junit.xml holds it.
    Junit,
}

/// `inbox.compose → field (line 3): button "Compose" in #inbox`.
pub fn resolution(name: &Name) -> String {
    let kind = match name.kind {
        NameKind::Screen => "screen",
        NameKind::Field => "field",
        NameKind::Alias => "alias",
        NameKind::Function => "function",
    };
    let selector = name.selector.as_ref().map(|selector| format!(": {selector}")).unwrap_or_default();
    let file = name.file.as_ref().map(|file| format!(" of {file}")).unwrap_or_default();
    format!("{} → {kind} (line {}{file}){selector}", name.name, name.line)
}

/// Rewrites text before anyone sees it: swaps secrets out.
pub type Redact<'a> = &'a (dyn Fn(&str) -> String + Sync);

/// Tells a run as it goes.
pub struct Reporter<'a, W: Write> {
    format: Format,
    out: W,
    redact: Option<Redact<'a>>,
}

impl<'a, W: Write> Reporter<'a, W> {
    pub fn new(format: Format, out: W) -> Self {
        Self { format, out, redact: None }
    }

    /// Passes every step and test through `redact` before telling it.
    pub fn redacting(mut self, redact: Redact<'a>) -> Self {
        self.redact = Some(redact);
        self
    }

    pub fn into_inner(self) -> W {
        self.out
    }

    /// Tells a debugger what happened, secrets swapped out of its text.
    pub fn debug_event(&mut self, mut event: serde_json::Value) {
        fn redacted(value: &mut serde_json::Value, redact: Redact) {
            match value {
                serde_json::Value::String(text) => *text = redact(text),
                serde_json::Value::Array(items) => items.iter_mut().for_each(|item| redacted(item, redact)),
                serde_json::Value::Object(object) => object.values_mut().for_each(|item| redacted(item, redact)),
                _ => {}
            }
        }
        if let Some(redact) = self.redact {
            redacted(&mut event, redact);
        }
        self.event(event);
    }

    fn event(&mut self, event: serde_json::Value) {
        let _ = writeln!(self.out, "{event}");
        let _ = self.out.flush();
    }

    /// The run's start; its seed is said on every run, so any run's random
    /// picks can be played again.
    pub fn run_start(&mut self, tests: usize, out: &Path, seed: u64) {
        match self.format {
            Format::Ndjson => self.event(
                serde_json::json!({"event": "run", "tests": tests, "out": out.display().to_string(), "seed": seed}),
            ),
            Format::Text | Format::Verbose => {
                let _ = writeln!(self.out, "seed {seed} (replay with --seed {seed})");
            }
            // Its output is the report alone; the seed is in it, or here.
            Format::Json => {}
            Format::Junit => eprintln!("slate: seed {seed} (replay with --seed {seed})"),
        }
    }

    /// A test begins: `test` is its report so far, for its name, file and,
    /// for a row of a data-driven test, its template.
    pub fn test_start(&mut self, test: &TestReport) {
        let (name, file) = (&test.name, test.file.as_deref());
        match self.format {
            Format::Ndjson => {
                let mut event = serde_json::json!({"event": "test", "name": name, "file": file});
                if let Some(template) = &test.template {
                    event["template"] = template.clone().into();
                }
                self.event(event)
            }
            Format::Verbose => {
                let _ = writeln!(self.out, "{name}{}", file.map(|file| format!(" ({file})")).unwrap_or_default());
            }
            _ => {}
        }
    }

    pub fn step(&mut self, test: &str, step: &StepReport) {
        let mut redacted;
        let step = match self.redact {
            Some(redact) => {
                redacted = step.clone();
                redacted.redact(redact);
                &redacted
            }
            None => step,
        };
        match self.format {
            Format::Ndjson => {
                let mut event = serde_json::to_value(step).unwrap_or_default();
                event["event"] = "step".into();
                event["test"] = test.into();
                self.event(event);
            }
            Format::Verbose => {
                let time = step.duration_ms.map(|ms| took(ms, step.settle_ms)).unwrap_or_default();
                let file = step.file.as_ref().map(|file| format!(" of {file}")).unwrap_or_default();
                let line = step.line.map(|line| format!("  line {line}{file}")).unwrap_or_default();
                let _ = writeln!(self.out, "  {} {}. {}{time}{line}", step.status.mark(), step.index, step.step);
                for name in &step.resolved {
                    let _ = writeln!(self.out, "      {}", resolution(name));
                }
                if let Some(problem) = &step.problem {
                    let _ = writeln!(self.out, "{}", indent(&problem_text(problem), 6));
                }
                for saved in &step.saved {
                    let _ = writeln!(self.out, "      saved {}", saved.path);
                }
            }
            _ => {}
        }
    }

    pub fn test_end(&mut self, test: &TestReport) {
        let mut redacted;
        let test = match self.redact {
            Some(redact) => {
                redacted = test.clone();
                redacted.redact(redact);
                &redacted
            }
            None => test,
        };
        match self.format {
            Format::Ndjson => {
                let mut event = serde_json::to_value(test).unwrap_or_default();
                event["event"] = "test_end".into();
                if let Some(object) = event.as_object_mut() {
                    object.remove("steps");
                }
                self.event(event);
            }
            Format::Text | Format::Verbose => {
                let verbose = self.format == Format::Verbose;
                let head = if verbose { "  =" } else { test.status.mark() };
                let _ = writeln!(self.out, "{head} {}{}", test.name, took(test.duration_ms, Some(test.settle_ms)));
                if let Some(problem) = &test.problem {
                    if !verbose && let Some(place) = test.place() {
                        let _ = writeln!(self.out, "    {place}:");
                    }
                    if !verbose || test.failed_step.is_none() {
                        let _ = writeln!(self.out, "{}", indent(&problem_text(problem), 6));
                    }
                }
                for saved in &test.saved {
                    let _ = writeln!(self.out, "    saved {}", saved.path);
                }
                for warning in &test.warnings {
                    let _ = writeln!(self.out, "    warning: {warning}");
                }
            }
            _ => {}
        }
    }

    pub fn run_end(&mut self, run: &Run, html: Option<&Path>) {
        match self.format {
            Format::Text | Format::Verbose => {
                let report = html.map(|path| format!(" · report: {}", path.display())).unwrap_or_default();
                let _ = writeln!(self.out, "{} in {}{report}", run.summary.describe(), seconds(run.duration_ms));
            }
            Format::Json => {
                let _ = writeln!(self.out, "{}", serde_json::to_string_pretty(run).unwrap_or_default());
            }
            Format::Ndjson => {
                let mut event = serde_json::json!({"event": "run_end", "duration_ms": run.duration_ms});
                event["summary"] = serde_json::to_value(run.summary).unwrap_or_default();
                event["report"] = html.map(|path| path.display().to_string()).into();
                self.event(event);
            }
            Format::Junit => {
                let _ = write!(self.out, "{}", junit(run));
            }
        }
        let _ = self.out.flush();
    }
}

fn problem_text(problem: &Problem) -> String {
    let kind = match problem.kind {
        Kind::Failure => "",
        Kind::Error => "error: ",
    };
    match (&problem.expected, &problem.actual) {
        // A check's miss is all actual: saying it twice says nothing more.
        (Some(expected), Some(actual)) if *actual == problem.message => {
            format!("{kind}expected: {expected}\nactual:   {actual}")
        }
        (Some(expected), Some(actual)) => {
            format!("{kind}{}\nexpected: {expected}\nactual:   {actual}", problem.message)
        }
        _ => format!("{kind}{}", problem.message),
    }
}

fn indent(text: &str, by: usize) -> String {
    text.lines().map(|line| format!("{:by$}{line}", "")).collect::<Vec<_>>().join("\n")
}

/// The run as JUnit XML: a suite for each file, a case for each test.
pub fn junit(run: &Run) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let summary = &run.summary;
    xml.push_str(&format!(
        "<testsuites name=\"slate\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\" time=\"{}\" \
         timestamp=\"{}\">\n",
        summary.tests,
        summary.failed,
        summary.errors,
        summary.skipped,
        junit_time(run.duration_ms),
        run.started
    ));
    let mut files: Vec<Option<&str>> = Vec::new();
    for test in &run.tests {
        if !files.contains(&test.file.as_deref()) {
            files.push(test.file.as_deref());
        }
    }
    for file in files {
        let tests: Vec<_> = run.tests.iter().filter(|test| test.file.as_deref() == file).cloned().collect();
        let summary = Summary::of(&tests);
        let time: u64 = tests.iter().map(|test| test.duration_ms).sum();
        let name = file.unwrap_or("slate");
        xml.push_str(&format!(
            "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\" time=\"{}\" \
             timestamp=\"{}\">\n",
            escape(name),
            summary.tests,
            summary.failed,
            summary.errors,
            summary.skipped,
            junit_time(time),
            run.started
        ));
        for test in &tests {
            xml.push_str(&junit_case(test, name));
        }
        xml.push_str("  </testsuite>\n");
    }
    xml.push_str("</testsuites>\n");
    xml
}

fn junit_case(test: &TestReport, suite: &str) -> String {
    let step = test.steps.iter().find(|step| Some(step.index) == test.failed_step).or(test.steps.first());
    let line = step.and_then(|step| step.line).map(|line| format!(" line=\"{line}\"")).unwrap_or_default();
    // A step of an imported function is on that file's line.
    let file = step.and_then(|step| step.file.as_deref()).or(test.file.as_deref());
    let file = file.map(|file| format!(" file=\"{}\"", escape(file))).unwrap_or_default();
    let mut xml = format!(
        "    <testcase name=\"{}\" classname=\"{}\" time=\"{}\"{file}{line}>\n",
        escape(&test.name),
        escape(suite),
        junit_time(test.duration_ms)
    );
    if let Some(problem) = &test.problem {
        let (tag, kind) = match problem.kind {
            Kind::Failure => ("failure", "failure"),
            Kind::Error => ("error", "infrastructure"),
        };
        let message = match test.place() {
            Some(place) => format!("{place}: {}", problem.message),
            None => problem.message.clone(),
        };
        let mut body = problem_text(problem);
        for step in &test.steps {
            let time = step.duration_ms.map(|ms| took(ms, step.settle_ms)).unwrap_or_default();
            body.push_str(&format!("\n{} {}. {}{time}", step.status.mark(), step.index, step.step));
        }
        xml.push_str(&format!(
            "      <{tag} message=\"{}\" type=\"{kind}\">{}</{tag}>\n",
            escape(&message),
            escape(&body)
        ));
    } else if test.status == Status::Skipped {
        xml.push_str("      <skipped/>\n");
    }
    let saved: Vec<&Saved> = test.steps.iter().flat_map(|step| &step.saved).chain(&test.saved).collect();
    if !saved.is_empty() {
        // The attachments plugin's form, which Jenkins and GitLab read.
        let lines: Vec<String> = saved.iter().map(|saved| format!("[[ATTACHMENT|{}]]", saved.path)).collect();
        xml.push_str(&format!("      <system-out>{}</system-out>\n", escape(&lines.join("\n"))));
    }
    xml.push_str("    </testcase>\n");
    xml
}

fn junit_time(ms: u64) -> String {
    format!("{:.3}", ms as f64 / 1000.)
}

/// Text made safe for XML and HTML, quotes included.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            // XML 1.0 can't hold most control characters at all.
            c if c.is_control() && !matches!(c, '\n' | '\r' | '\t') => escaped.push('\u{FFFD}'),
            c => escaped.push(c),
        }
    }
    escaped
}

const HTML: &str = include_str!("report.html");

/// `report.html`: one file, no network, that reads the run from JSON inside it.
pub fn html(run: &Run) -> String {
    let json = serde_json::to_string(run).unwrap_or_else(|_| "{}".into());
    // Nothing in the JSON may end the script element it sits in.
    let json = json.replace("</", "<\\/").replace("<!--", "<\\!--");
    let title = format!("Slate run · {}", run.summary.describe());
    HTML.replacen("{{TITLE}}", &escape(&title), 1).replacen("{{RUN}}", &json, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(index: usize, status: Status) -> StepReport {
        let mut step = StepReport::new(index, format!("press \"s{index}\""), Some(index + 1), status);
        step.duration_ms = Some(120);
        step
    }

    fn passed() -> TestReport {
        let mut test = TestReport::new("login", Some("login.json".into()));
        test.steps = vec![step(1, Status::Passed), step(2, Status::Passed)];
        test.duration_ms = 1500;
        test
    }

    fn failed() -> TestReport {
        let mut test = TestReport::new("checkout", Some("checkout.json".into()));
        test.steps = vec![step(1, Status::Passed), step(2, Status::Failed), step(3, Status::Skipped)];
        test.steps[1].problem = Some(Problem::failure("expected 3 rows, got 2"));
        test.steps[1].saved.push(Saved { kind: SavedKind::Shot, path: "captures/checkout-failure.png".into() });
        test.fail(Problem::failure("expected 3 rows, got 2"), Some(2));
        test.duration_ms = 800;
        test
    }

    fn errored() -> TestReport {
        let mut test = TestReport::new("<settings>", None);
        test.fail(Problem::error("no answer from http://127.0.0.1:7528/info"), None);
        test
    }

    fn run(tests: Vec<TestReport>) -> Run {
        Run::new(UNIX_EPOCH + Duration::from_secs(1_765_740_420), Duration::from_millis(2300), Path::new("run"), tests)
    }

    fn told(format: Format, run: &Run) -> String {
        let mut reporter = Reporter::new(format, Vec::new());
        reporter.run_start(run.tests.len(), Path::new(&run.out), 7);
        for test in &run.tests {
            reporter.test_start(test);
            for step in &test.steps {
                reporter.step(&test.name, step);
            }
            reporter.test_end(test);
        }
        reporter.run_end(run, Some(Path::new("run/report.html")));
        String::from_utf8(reporter.into_inner()).unwrap()
    }

    #[test]
    fn settling_is_told_per_step_and_summed_per_test_and_run() {
        let mut settled = passed();
        settled.steps[0].duration_ms = Some(1200);
        settled.steps[0].settle_ms = Some(300);
        settled.settle_ms = 300;
        let run = run(vec![settled, failed()]);
        assert_eq!(run.settle_ms, 300);

        let json = serde_json::to_value(&run).unwrap();
        assert_eq!(json["settle_ms"], 300);
        assert_eq!(json["tests"][0]["settle_ms"], 300);
        assert_eq!(json["tests"][0]["steps"][0]["settle_ms"], 300);
        assert!(json["tests"][0]["steps"][1].get("settle_ms").is_none(), "a step that didn't settle leaves it out");
        assert!(json["tests"][1].get("settle_ms").is_none(), "so does a test");
        let back: Run = serde_json::from_value(json).unwrap();
        assert_eq!(back, run);

        let verbose = told(Format::Verbose, &run);
        assert!(verbose.contains("press \"s1\" (1.20s, 300ms settling)"), "{verbose}");
        assert!(verbose.contains("press \"s2\" (120ms)"), "{verbose}");
        assert!(verbose.contains("login (1.50s, 300ms settling)"), "{verbose}");
        let mut failed = failed();
        failed.steps[0].settle_ms = Some(40);
        let junit = told(Format::Junit, &super::tests::run(vec![failed]));
        assert!(junit.contains("1. press &quot;s1&quot; (120ms, 40ms settling)"), "{junit}");
    }

    #[test]
    fn the_exit_code_says_what_went_wrong() {
        assert_eq!(Summary::of(&[passed()]).code(), Code::Pass);
        assert_eq!(Summary::of(&[passed(), failed()]).code(), Code::Failed);
        assert_eq!(Summary::of(&[failed(), errored()]).code(), Code::Connect);
        assert_eq!(Summary::of(&[]).code(), Code::Pass);
        assert_eq!(
            [Code::Pass, Code::Failed, Code::Parse, Code::Connect, Code::Config].map(|c| c as u8),
            [0, 1, 2, 3, 4]
        );
    }

    #[test]
    fn failures_and_errors_are_counted_apart() {
        let summary = Summary::of(&[passed(), failed(), errored(), errored()]);
        assert_eq!(summary, Summary { tests: 4, passed: 1, failed: 1, errors: 2, skipped: 0 });
        assert_eq!(summary.describe(), "1 passed, 1 failed, 2 errors");
        let fine = Summary { tests: 2, passed: 2, failed: 0, errors: 0, skipped: 0 };
        assert_eq!(fine.describe(), "2 passed");
    }

    #[test]
    fn server_codes_are_failures_or_errors() {
        let server = |code: &str| Failure::Server { status: 400, code: code.into(), message: "m".into() };
        for code in ["no_node", "timeout", "ambiguous", "disabled", "out_of_view", "failed", "no_action", "stale"] {
            assert_eq!(Problem::from(server(code)).kind, Kind::Failure, "{code}");
        }
        for code in ["bad_request", "unauthorized", "unsupported", "internal", "no_endpoint"] {
            assert_eq!(Problem::from(server(code)).kind, Kind::Error, "{code}");
        }
        assert_eq!(Problem::from(Failure::Unreachable("down".into())).kind, Kind::Error);
    }

    #[test]
    fn a_check_that_misses_expected_the_check_and_got_what_it_saw() {
        let step = |json: &str| slate::steps::parse(json).unwrap().remove(0);
        let miss = r#"Button "Send" (id "send") at 10,20 is enabled"#;
        let problem = Problem::failure(miss).of_step(&step(r#"[{"expect": {"node": "send", "is": "disabled"}}]"#));
        assert_eq!(problem.expected.as_deref(), Some(r#""send" is disabled"#));
        assert_eq!(problem.actual.as_deref(), Some(miss));
        assert_eq!(problem.message, miss);
        let until = step(r#"[{"until": {"node": "send", "is": "disabled"}}]"#);
        assert_eq!(Problem::failure(miss).of_step(&until).expected.as_deref(), Some(r#""send" is disabled"#));
        // Waiting for a node, any other step, or an error, stays as it was.
        let gone = Problem::failure("no node is \"gone\" after 100 ms");
        assert_eq!(gone.clone().of_step(&step(r#"[{"until": "gone"}]"#)), gone);
        assert_eq!(gone.clone().of_step(&step(r#"[{"press": "gone"}]"#)), gone);
        let error = Problem::error("unreachable");
        assert_eq!(error.clone().of_step(&step(r#"[{"expect": "send"}]"#)), error);
        let told = problem_text(&problem);
        assert_eq!(told, format!("expected: \"send\" is disabled\nactual:   {miss}"));
    }

    #[test]
    fn expected_and_actual_are_read_from_the_message() {
        let read = |text: &str| expected_actual(text);
        assert_eq!(read("count: expected 3 rows, got 2"), Some(("3 rows".into(), "2".into())));
        assert_eq!(read("expected \"Hi\" but got \"Hey\"."), Some(("\"Hi\"".into(), "\"Hey\"".into())));
        assert_eq!(
            read("label expected to be \"a, b\", but was \"c\""),
            Some(("to be \"a, b\"".into(), "\"c\"".into()))
        );
        assert_eq!(read("no node is \"send\""), None);
        assert_eq!(read("expected nothing"), None);
        let problem = Problem::failure("expected enabled, got disabled");
        assert_eq!((problem.expected.as_deref(), problem.actual.as_deref()), (Some("enabled"), Some("disabled")));
    }

    #[test]
    fn text_tells_each_test_and_the_problem_where_it_is() {
        let text = told(Format::Text, &run(vec![passed(), failed(), errored()]));
        assert_eq!(
            text,
            "seed 7 (replay with --seed 7)\n\
             ✓ login (1.50s)\n\
             ✗ checkout (800ms)\n    checkout.json:3, step 2 (press \"s2\"):\n      expected 3 rows, got 2\n      \
             expected: 3 rows\n      actual:   2\n\
             ! <settings> (0ms)\n      error: no answer from http://127.0.0.1:7528/info\n\
             1 passed, 1 failed, 1 error in 2.30s · report: run/report.html\n"
        );
    }

    #[test]
    fn verbose_tells_every_step_with_its_time_and_line() {
        let text = told(Format::Verbose, &run(vec![failed()]));
        assert!(
            text.starts_with(
                "seed 7 (replay with --seed 7)\ncheckout (checkout.json)\n  ✓ 1. press \"s1\" (120ms)  line 2\n"
            ),
            "{text}"
        );
        assert!(text.contains("  ✗ 2. press \"s2\" (120ms)  line 3\n      expected 3 rows, got 2\n"), "{text}");
        assert!(text.contains("      saved captures/checkout-failure.png\n  - 3. press \"s3\""), "{text}");
    }

    #[test]
    fn ndjson_is_one_event_a_line() {
        let text = told(Format::Ndjson, &run(vec![passed(), failed()]));
        let events: Vec<serde_json::Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let kinds: Vec<&str> = events.iter().map(|event| event["event"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            ["run", "test", "step", "step", "test_end", "test", "step", "step", "step", "test_end", "run_end"]
        );
        assert_eq!(events[0]["seed"], 7, "the run's seed is said, to play its random picks again");
        assert_eq!(events[7]["status"], "failed");
        assert_eq!(events[7]["problem"]["expected"], "3 rows");
        assert_eq!(events[9]["failed_step"], 2);
        assert!(events[9].get("steps").is_none());
        assert_eq!(events[10]["summary"]["failed"], 1);
    }

    #[test]
    fn json_is_the_whole_run() {
        let run = run(vec![passed(), failed()]);
        let text = told(Format::Json, &run);
        let read: Run = serde_json::from_str(&text).unwrap();
        assert_eq!(read, run);
        assert_eq!(read.started, "2025-12-14T19:27:00Z");
    }

    #[test]
    fn junit_has_a_suite_a_file_and_failures_apart_from_errors() {
        let xml = junit(&run(vec![passed(), failed(), errored()]));
        assert!(xml.contains("<testsuites name=\"slate\" tests=\"3\" failures=\"1\" errors=\"1\" skipped=\"0\""));
        assert!(xml.contains("<testsuite name=\"checkout.json\" tests=\"1\" failures=\"1\" errors=\"0\""));
        assert!(xml.contains("<testcase name=\"login\" classname=\"login.json\" time=\"1.500\" file=\"login.json\""));
        assert!(xml.contains(
            "<failure message=\"checkout.json:3, step 2 (press &quot;s2&quot;): expected 3 rows, got 2\" \
             type=\"failure\">"
        ));
        assert!(xml.contains("<testcase name=\"&lt;settings&gt;\" classname=\"slate\""));
        assert!(xml.contains("<error message=\"no answer from http://127.0.0.1:7528/info\" type=\"infrastructure\">"));
        assert!(xml.contains("[[ATTACHMENT|captures/checkout-failure.png]]"));
        assert_eq!(xml.matches("<testsuite ").count(), 3);
    }

    #[test]
    fn the_html_holds_the_run_and_nothing_in_it_ends_its_script() {
        let mut test = failed();
        test.name = "</script><script>alert(1)</script>".into();
        let html = html(&run(vec![test]));
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(!html.contains("</script><script>alert"));
        assert!(!html.contains("{{RUN}}"));
        assert!(html.contains("<title>Slate run · 0 passed, 1 failed</title>"));
        let start = html.find("id=\"run\">").unwrap() + "id=\"run\">".len();
        let end = start + html[start..].find("</script>").unwrap();
        let read: Run = serde_json::from_str(&html[start..end]).unwrap();
        assert_eq!(read.tests[0].name, "</script><script>alert(1)</script>");
    }

    #[test]
    fn the_run_folder_gets_its_three_files() {
        let dir = tempfile::tempdir().unwrap();
        let html = run(vec![passed()]).write(dir.path()).unwrap();
        assert_eq!(html, dir.path().join("report.html"));
        for name in ["report.json", "junit.xml", "report.html"] {
            assert!(dir.path().join(name).is_file(), "{name}");
        }
    }

    #[test]
    fn utc_times_read_as_rfc3339() {
        assert_eq!(utc(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        assert_eq!(utc(UNIX_EPOCH + Duration::from_secs(951_782_400)), "2000-02-29T00:00:00Z");
        assert_eq!(utc(UNIX_EPOCH + Duration::from_secs(1_797_276_659)), "2026-12-14T19:30:59Z");
    }

    #[test]
    fn saved_paths_are_from_the_run_folder() {
        let saved = Saved::new(SavedKind::Shot, Path::new("/r"), Path::new("/r/captures/a.png"));
        assert_eq!(saved.path, "captures/a.png");
    }
}
