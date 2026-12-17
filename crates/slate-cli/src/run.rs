//! `slate drive` and `slate check`: steps files and `.slate` test files
//! (`lang.rs`) read as tests, each step with the line it's on, played and
//! told as a run (`report.rs`).
//!
//! A steps file holds the app's steps (`slate::steps::Step`) and the
//! runner's own: `{"record": "name"}` starts a recording and
//! `{"stop_record": "name"}` stops it (`record.rs`), and `{"settle": false}`
//! stops the runner waiting for the app to be idle after each step that acts
//! (`{"settle": true}` starts it again). The runner's steps never go to the
//! app.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};
use slate::steps::{self, Accessibility, Compare, NodeValue, SetValue, Step};
use slate::test_lang::values::{Eval, Expr, Statement};
use slate::test_lang::{Ask, Flow, Guard, Hole, Imported, Name, NameKind, Over, Param, Rows, RunVars, Values, When};
use slate::wire::Info;

use crate::DriveArgs;
use crate::client::Client;
use crate::config::{self, Set, Vars};
use crate::debug::{Breakpoint, Command, Debugger};
use crate::doctor::Look;
use crate::drive::Launch;
use crate::env::{self, Environment, Provided, Record};
use crate::lang;
use crate::launch::{self, Instances, Want};
use crate::record::{self, Encoding, Recorder, Video};
use crate::remote;
use crate::report::{
    Code, Exit, Format, Problem, Reporter, Run, Saved, SavedKind, Status, StepReport, TestReport, millis,
};
use crate::rerun::{Failed, Held as WarmApps, Session, Watched};
use crate::tell::{self, Befores, Folders, Judged};
use crate::values::{self, Done, Scope, Value as Held};
use crate::visual::{self, Baselines};

/// When Slate shoots the app by itself, `--shots`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Shots {
    /// After a test that fails, as captures/<test>-failure.png.
    #[default]
    Failure,
    /// After every test, as captures/<test>-end.png (or -failure.png).
    Every,
    Never,
}

/// One line of a steps file.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "a steps file has tens of lines, not thousands")]
pub enum Item {
    Step(Step),
    /// Start a recording, saved as `<name>.gif` or `<name>.mp4`.
    Record {
        name: String,
        encoding: Option<Encoding>,
    },
    StopRecord(String),
    /// Whether to wait for the app to be idle after each step that acts,
    /// from here to the end of the test: `settle off`, `settle on`.
    Settle(bool),
    /// A `.slate` line with values in it, worked out as the test plays.
    Value(Eval),
    /// A `.slate` function called: its arguments worked out as it plays.
    Call {
        name: String,
        args: Vec<Expr>,
        code: String,
        /// The variable its `return` goes in, for `let x = f()`.
        bind: Option<String>,
    },
    /// A `.slate` block's lines, played as its flow says.
    Block {
        flow: Flow,
        code: String,
        lines: Vec<Line>,
    },
    /// `return`, in a function: it ends, giving the value.
    Return {
        value: Option<Expr>,
        code: String,
    },
    /// A `.slate` line with `${…}` in it: its item with the test's values
    /// filled in as it plays.
    Fill {
        holes: Vec<Hole>,
        item: Box<Item>,
    },
}

impl Item {
    pub fn describe(&self) -> String {
        match self {
            Item::Step(step) => step.describe(),
            Item::Record { name, .. } => format!("record {name:?}"),
            Item::StopRecord(name) => format!("stop_record {name:?}"),
            Item::Settle(on) => format!("settle {}", if *on { "on" } else { "off" }),
            Item::Value(eval) => eval.code.clone(),
            Item::Call { code, .. } | Item::Block { code, .. } | Item::Return { code, .. } => code.clone(),
            Item::Fill { holes, item } => {
                holes.iter().fold(item.describe(), |text, hole| text.replace(&hole.token, &hole.written()))
            }
        }
    }

    /// The item, a block's or a call's under its `${…}`.
    fn inner(&self) -> &Item {
        match self {
            Item::Fill { item, .. } => item,
            item => item,
        }
    }

    /// The item with `values` where its `${…}` were. A block's own lines keep
    /// theirs, to fill as they play.
    fn filled(&self, values: &Values) -> Result<Item, String> {
        Ok(match self {
            Item::Step(step) => Item::Step(values.step(step)?),
            Item::Record { name, encoding } => Item::Record { name: values.name(name), encoding: *encoding },
            Item::StopRecord(name) => Item::StopRecord(values.name(name)),
            Item::Settle(on) => Item::Settle(*on),
            Item::Value(eval) => Item::Value(values.eval(eval)?),
            Item::Call { name, args, code, bind } => Item::Call {
                name: name.clone(),
                args: args.iter().map(|arg| values.expr(arg)).collect::<Result<_, _>>()?,
                code: values.text(code),
                bind: bind.clone(),
            },
            Item::Block { flow, code, lines } => {
                Item::Block { flow: values.flow(flow)?, code: values.text(code), lines: lines.clone() }
            }
            Item::Return { value, code } => Item::Return {
                value: value.as_ref().map(|value| values.expr(value)).transpose()?,
                code: values.text(code),
            },
            Item::Fill { item, .. } => item.filled(values)?,
        })
    }
}

/// A `.slate` file's function, which its tests' calls play.
#[derive(Clone, Debug, PartialEq)]
pub struct Function {
    pub params: Vec<Param>,
    /// The line `fn` is on.
    pub line: usize,
    pub lines: Vec<Line>,
    /// The file it's in, when that's one the test's file imports: its lines
    /// are that file's.
    pub from: Option<Arc<Imported>>,
}

/// A `.slate` file's `before` or `after` block, which plays around its
/// tests.
#[derive(Clone, Debug, PartialEq)]
pub struct Hook {
    pub when: When,
    /// The line `before` or `after` is on.
    pub line: usize,
    pub lines: Vec<Line>,
    /// The file it's in, when that's one the test's file imports: its lines
    /// are that file's.
    pub from: Option<Arc<Imported>>,
    /// The global file's: its `all` blocks go around the app's whole run.
    pub global: bool,
}

/// An item and the line of the file it starts on.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub item: Item,
    pub line: usize,
}

/// A steps file, or a `.slate` file's test block, read as a test.
#[derive(Clone, Debug, PartialEq)]
pub struct Test {
    /// The steps file's name without `.json`, or the test block's, made
    /// unique in the run.
    pub name: String,
    /// A test block's tags, for `--tags` and `--exclude-tags`.
    pub tags: Vec<String>,
    /// A test block's needs: what the run's `--env` must provide for it to
    /// play (`env.rs`).
    pub needs: Vec<String>,
    /// The file as given.
    pub file: String,
    pub path: PathBuf,
    pub lines: Vec<Line>,
    /// The steps file's text with its `${…}` filled in, when it has any; a
    /// test block's steps as JSON, always.
    pub expanded: Option<String>,
    /// The functions of its `.slate` file, by name.
    pub functions: Arc<BTreeMap<String, Function>>,
    /// The screens, fields and aliases its `.slate` file's lines name, by line.
    pub names: Arc<BTreeMap<usize, Vec<Name>>>,
    /// The `before` and `after` blocks it plays in, outermost first.
    pub hooks: Arc<Vec<Hook>>,
    /// A data-driven test's name as written, `${…}` and all, before and
    /// after it's made a test of each row: `-t` finds its rows by it.
    pub template: Option<String>,
    /// A data-driven test's `for`: what the run makes a test of each row from.
    pub rows: Option<Arc<Rows>>,
    /// A data-driven test's row: the item's name and its value.
    pub row: Option<(String, Held)>,
}

impl Test {
    /// The app's steps, without the runner's.
    pub fn steps(&self) -> Vec<Step> {
        self.lines
            .iter()
            .filter_map(|line| match &line.item {
                Item::Step(step) => Some(step.clone()),
                _ => None,
            })
            .collect()
    }

    /// Whether a step compares a picture, which `--to` alone can do.
    pub fn compares(&self) -> bool {
        self.leaves(&self.lines).iter().any(|item| matches!(item.inner(), Item::Step(Step::Compare(_))))
    }

    /// Whether a step checks a state the tree reports, `expect #row is
    /// selected` or `wait for #row is selected`, in the test or its hooks:
    /// then the steps that act are shot before they play, for the check to
    /// look at the node's pixels ([`tell`]).
    pub fn checks_states(&self) -> bool {
        let hooks = self.hooks.iter().flat_map(|hook| self.leaves(&hook.lines));
        self.leaves(&self.lines).into_iter().chain(hooks).any(|item| match item.inner() {
            Item::Step(Step::Expect(check)) => check.tree_state().is_some(),
            Item::Step(Step::Until(until)) => until.check().tree_state().is_some(),
            _ => false,
        })
    }

    /// Whether a line is the runner's own: a recording, a value line, a
    /// call or a block.
    pub fn records(&self) -> bool {
        self.lines.iter().any(|line| !matches!(line.item, Item::Step(_)))
    }

    /// Whether a line has values in it, which only the runner works out.
    pub fn has_values(&self) -> bool {
        self.leaves(&self.lines).iter().any(|item| matches!(item, Item::Value(_) | Item::Fill { .. }))
    }

    /// Whether a line calls a function or is a block.
    pub fn has_flow(&self) -> bool {
        self.lines.iter().any(|line| matches!(line.item.inner(), Item::Call { .. } | Item::Block { .. }))
    }

    /// The items `lines` play, blocks' and called functions' too, each
    /// function's once.
    fn leaves<'t>(&'t self, lines: &'t [Line]) -> Vec<&'t Item> {
        let mut found = Vec::new();
        self.walk(lines, &mut Vec::new(), &mut found, &mut Vec::new());
        found
    }

    /// The blocks `lines` open, blocks' and called functions' too.
    fn flows<'t>(&'t self, lines: &'t [Line]) -> Vec<&'t Flow> {
        let mut flows = Vec::new();
        self.walk(lines, &mut Vec::new(), &mut Vec::new(), &mut flows);
        flows
    }

    fn walk<'t>(
        &'t self,
        lines: &'t [Line],
        called: &mut Vec<&'t str>,
        found: &mut Vec<&'t Item>,
        flows: &mut Vec<&'t Flow>,
    ) {
        for line in lines {
            match line.item.inner() {
                Item::Block { flow, lines, .. } => {
                    flows.push(flow);
                    self.walk(lines, called, found, flows);
                }
                Item::Call { name, .. } => {
                    if let Some((name, function)) = self.functions.get_key_value(name.as_str())
                        && !called.contains(&name.as_str())
                    {
                        called.push(name);
                        self.walk(&function.lines, called, found, flows);
                    }
                }
                _ => found.push(&line.item),
            }
        }
    }

    /// The report before anything plays: every step skipped.
    pub fn report(&self) -> TestReport {
        let mut report = TestReport::new(&self.name, Some(self.file.clone()));
        report.template = self.template.clone();
        report.steps = self
            .lines
            .iter()
            .enumerate()
            .map(|(index, line)| StepReport::new(index + 1, line.item.describe(), Some(line.line), Status::Skipped))
            .collect();
        report
    }
}

/// Fills a steps file's run variables in, and says which a `.slate` file
/// may name. A file a test file imports, and the global file, take the
/// test file's run variables: those its slate.toml and `--var` give.
pub trait Expander {
    /// The text of the file at `path` with its `${…}` filled in with the run
    /// variables of the test file at `test`: `path` itself, or a file that
    /// imports it.
    fn expand(&mut self, test: &Path, path: &Path, text: &str) -> Result<String, String>;

    /// A file about to be read: a test file, an import or the global file.
    fn seen(&mut self, path: &Path) {
        let _ = path;
    }

    /// The run variables the test file at `test`, and each file it imports,
    /// may name: any, unless it's known which.
    fn run_vars(&mut self, test: &Path) -> RunVars {
        let _ = test;
        RunVars::Any
    }
}

impl<F: FnMut(&Path, &str) -> Result<String, String>> Expander for F {
    fn expand(&mut self, _: &Path, path: &Path, text: &str) -> Result<String, String> {
        self(path, text)
    }
}

/// Fills a steps file's `${…}` in: its path and text in, the text out.
pub type Expand<'a> = &'a mut dyn Expander;

/// The run variables of the file at `path`: those slate.toml, its folder's
/// file and `--var` declare, and slate's own. Any, when they can't be read.
fn run_vars(explicit: Option<&Path>, path: &Path, flags: &config::Flags) -> RunVars {
    match config::vars_for(explicit, path, flags) {
        Ok(vars) => {
            RunVars::Known(vars.0.into_keys().chain(config::BUILT_INS.iter().map(|name| (*name).to_owned())).collect())
        }
        Err(_) => RunVars::Any,
    }
}

/// The run's variables filled into each file it reads, `.slate` files'
/// leaving the test's values for their lines to fill.
struct RunFill<'a> {
    explicit: Option<&'a Path>,
    flags: &'a config::Flags,
    /// The variables of each file with a secret, for the report to hide.
    secrets: Vec<Vars>,
    /// Where each file read is noted, for `--watch`.
    watched: &'a mut Watched,
}

impl Expander for RunFill<'_> {
    fn seen(&mut self, path: &Path) {
        self.watched.note(path);
    }

    fn expand(&mut self, test: &Path, path: &Path, text: &str) -> Result<String, String> {
        let vars = config::vars_for(self.explicit, test, self.flags)?;
        let expanded = if lang::is_test_file(path) { vars.expand_slate(text)? } else { vars.expand_json(text, &[])? };
        if vars.has_secrets() {
            self.secrets.push(vars);
        }
        Ok(expanded)
    }

    fn run_vars(&mut self, test: &Path) -> RunVars {
        run_vars(self.explicit, test, self.flags)
    }
}

/// `slate check`'s: the files as written, with the names of their run
/// variables.
struct Unfilled;

impl Expander for Unfilled {
    fn expand(&mut self, _: &Path, _: &Path, text: &str) -> Result<String, String> {
        Ok(text.to_owned())
    }

    fn run_vars(&mut self, test: &Path) -> RunVars {
        run_vars(None, test, &config::Flags::default())
    }
}

/// Leaves a file's `${…}` as they are.
pub fn unexpanded(_: &Path, text: &str) -> Result<String, String> {
    Ok(text.to_owned())
}

/// Why a steps file wasn't read.
enum Unread {
    /// Its variables couldn't be filled in.
    Expand(String),
    Parse(String),
}

/// Reads a steps file as a test, or a `.slate` file as its tests, as
/// written: each `${…}` naming a run variable or a test's value.
pub fn read(path: &Path) -> Result<Vec<Test>, String> {
    read_with(path, &mut Unfilled).map_err(|(Unread::Expand(problem) | Unread::Parse(problem))| problem)
}

fn read_with(path: &Path, expand: Expand) -> Result<Vec<Test>, Unread> {
    expand.seen(path);
    let text =
        std::fs::read_to_string(path).map_err(|error| Unread::Parse(format!("reading {}: {error}", path.display())))?;
    let file = path.display().to_string();
    let expanded = expand.expand(path, path, &text).map_err(|problem| Unread::Expand(format!("{file}: {problem}")))?;
    if lang::is_test_file(path) {
        return lang::tests(path, &expanded, expand).map_err(Unread::Parse);
    }
    let lines = parse(&expanded).map_err(|problem| Unread::Parse(format!("{file}:{problem}")))?;
    let name = path.file_stem().map_or_else(|| file.clone(), |stem| stem.to_string_lossy().into_owned());
    let expanded = (expanded != text).then_some(expanded);
    Ok(vec![Test {
        name,
        tags: Vec::new(),
        needs: Vec::new(),
        file,
        path: path.to_owned(),
        lines,
        expanded,
        functions: Default::default(),
        names: Default::default(),
        hooks: Default::default(),
        template: None,
        rows: None,
        row: None,
    }])
}

/// Reads the steps files, giving every problem in all of them at once.
#[cfg(test)]
pub fn read_all(paths: &[PathBuf]) -> Result<Vec<Test>, Exit> {
    read_all_with(paths, &mut unexpanded)
}

/// Reads the steps files with their variables filled in by `expand`.
pub fn read_all_with(paths: &[PathBuf], expand: Expand) -> Result<Vec<Test>, Exit> {
    let mut tests = Vec::new();
    let (mut unset, mut problems) = (Vec::new(), Vec::new());
    for path in paths {
        match read_with(path, expand) {
            Ok(read) => tests.extend(read),
            Err(Unread::Expand(problem)) => unset.push(problem),
            Err(Unread::Parse(problem)) => problems.push(problem),
        }
    }
    if !problems.is_empty() {
        return Err(Exit::parse(problems.join("\n")));
    }
    if !unset.is_empty() {
        return Err(Exit::config(unset.join("\n")));
    }
    unique(&mut tests);
    Ok(tests)
}

/// Two tests with one name, from two folders or files, get a folder each.
fn unique(tests: &mut [Test]) {
    for index in 0..tests.len() {
        let mut name = tests[index].name.clone();
        let mut count = 1;
        while tests[..index].iter().any(|test| test.name == name) {
            count += 1;
            name = format!("{}-{count}", tests[index].name);
        }
        tests[index].name = name;
    }
}

/// Parses a steps file's text. A problem reads `<line>: …` or
/// `<line>:<column>: …`, for the file's name to go in front.
pub fn parse(text: &str) -> Result<Vec<Line>, String> {
    let values: Vec<Value> = serde_json::from_str(text).map_err(|error| {
        let said = error.to_string();
        let said = said.rfind(" at line ").map_or(said.as_str(), |at| &said[..at]).to_owned();
        format!("{}:{}: {said}; a steps file is a JSON list of steps", error.line(), error.column())
    })?;
    let starts = starts(text);
    let mut lines = Vec::new();
    let mut names: Vec<(String, &str)> = Vec::new();
    let mut recording: Vec<String> = Vec::new();
    for (index, value) in values.into_iter().enumerate() {
        let line = starts.get(index).map_or(1, |start| text[..*start].matches('\n').count() + 1);
        let problem = |problem: String| format!("{line}: step {}: {problem}", index + 1);
        let item = item(value, line).map_err(problem)?;
        for leaf in leaves(&item) {
            let named = match leaf {
                Item::Step(
                    Step::Shot(name) | Step::Menus(name) | Step::Tree(name) | Step::Compare(Compare { name, .. }),
                ) => Some((name, "a shot, menus, tree or compare")),
                Item::Record { name, .. } => Some((name, "a recording")),
                _ => None,
            };
            if let Some((name, kind)) = named {
                if let Some((_, other)) = names.iter().find(|(seen, _)| seen == name) {
                    return Err(problem(format!("there's already {other} called {name:?}")));
                }
                names.push((name.clone(), kind));
            }
            match leaf {
                Item::Record { name, .. } => recording.push(name.clone()),
                Item::StopRecord(name) => {
                    let Some(at) = recording.iter().position(|running| running == name) else {
                        return Err(problem(format!("no recording called {name:?} is running")));
                    };
                    recording.remove(at);
                }
                _ => {}
            }
        }
        lines.push(Line { item, line });
    }
    Ok(lines)
}

/// A steps file item and the items in its block, in order.
fn leaves(item: &Item) -> Vec<&Item> {
    match item {
        Item::Block { lines, .. } => lines.iter().flat_map(|line| leaves(&line.item)).collect(),
        item => vec![item],
    }
}

/// One item of a steps file, at `line`: a step, or a runner item.
fn item(value: Value, line: usize) -> Result<Item, String> {
    let runner = value.as_object().filter(|form| form.len() == 1).and_then(|form| {
        let (key, body) = form.iter().next()?;
        matches!(key.as_str(), "record" | "stop_record" | "settle" | "in_window").then(|| (key.clone(), body.clone()))
    });
    if let Some((key, body)) = runner {
        if key == "in_window" {
            return in_window(body, line);
        }
        return runner_item(&key, body);
    }
    let text = Value::Array(vec![value]).to_string();
    let step = steps::parse(&text).map_err(|problem| match problem.strip_prefix("step 1 (") {
        // `steps::parse` names the step `step 1`, in a list of one.
        Some(rest) => rest.split_once("): ").map_or(problem.clone(), |(_, said)| said.to_owned()),
        // Where in the one step the JSON went wrong says nothing about the file.
        None => {
            let said = problem.strip_prefix("not a list of steps: ").unwrap_or(&problem);
            said.rfind(" at line ").map_or(said, |at| &said[..at]).to_owned()
        }
    })?;
    Ok(Item::Step(step.into_iter().next().ok_or("no step")?))
}

/// `{"in_window": {"window": "Accounts", "steps": […]}}`: the steps play
/// in that window, as in a `.slate` file's `in window "Accounts" { … }`.
fn in_window(body: Value, line: usize) -> Result<Item, String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct InWindow {
        window: String,
        steps: Vec<Value>,
    }
    const SHAPE: &str = r#"in_window takes {"window": "<title or id>", "steps": […]}"#;
    let block: InWindow = serde_json::from_value(body).map_err(|error| format!("{SHAPE}: {error}"))?;
    if block.window.trim().is_empty() {
        return Err("in_window needs the window's title or id".into());
    }
    let lines = block
        .steps
        .into_iter()
        .enumerate()
        .map(|(index, value)| {
            item(value, line)
                .map(|item| Line { item, line })
                .map_err(|problem| format!("in_window step {}: {problem}", index + 1))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let code = format!("in window {:?}", block.window);
    Ok(Item::Block { flow: Flow::Window(block.window), code, lines })
}

fn runner_item(key: &str, body: Value) -> Result<Item, String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Record {
        name: String,
        format: Option<Encoding>,
    }
    if key == "settle" {
        return body.as_bool().map(Item::Settle).ok_or_else(|| "settle is true or false".into());
    }
    let (name, encoding) = match body {
        Value::String(name) => (name, None),
        Value::Object(_) if key == "record" => {
            let record: Record = serde_json::from_value(body).map_err(|error| format!("record: {error}"))?;
            (record.name, record.format)
        }
        _ if key == "record" => {
            return Err("record takes a name, or {\"name\": …, \"format\": \"gif\" or \"mp4\"}".into());
        }
        _ => return Err("stop_record takes the name of the recording".into()),
    };
    let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ');
    if name.is_empty() || name.starts_with('.') || !name.chars().all(fine) {
        return Err(format!(
            "{name:?} can't name a recording: use letters, digits, spaces, '-', '_' and '.', not first"
        ));
    }
    Ok(match key {
        "record" => Item::Record { name, encoding },
        _ => Item::StopRecord(name),
    })
}

/// Where each element of a JSON list starts in `text`, for the line it's on.
fn starts(text: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let (mut depth, mut in_string, mut escaped, mut expecting) = (0usize, false, false, false);
    for (at, c) in text.char_indices() {
        if in_string {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        if c.is_whitespace() {
            continue;
        }
        if expecting && depth == 1 && c != ']' {
            starts.push(at);
        }
        expecting = false;
        match c {
            '"' => in_string = true,
            '[' | '{' => {
                depth += 1;
                expecting = depth == 1;
            }
            ']' | '}' => depth = depth.saturating_sub(1),
            ',' => expecting = depth == 1,
            _ => {}
        }
    }
    starts
}

/// How a run plays its tests.
pub struct Options {
    pub shots: Shots,
    /// Record each whole test.
    pub record: bool,
    /// How to save recordings that don't say.
    pub encoding: Encoding,
    pub ffmpeg: Option<PathBuf>,
    /// Save the pictures `compare` steps find new or different.
    pub update_baselines: bool,
    /// Pauses at breakpoints: `--break-at`.
    pub debug: Option<Debugger>,
    /// Reads each screen the tests pass through: `slate doctor ids`.
    pub walk: Option<Arc<dyn Look>>,
    /// What random picks start from: `--seed`, or one made for the run.
    pub seed: u64,
    /// The run's secrets, masked in files a test saves.
    pub secrets: Vec<Vars>,
    /// The most milliseconds the app is given to be idle after each step
    /// that acts, or none when the run doesn't wait for it: `[run] settle`
    /// and `[timeouts] settle` in slate.toml.
    pub settle: Option<u64>,
}

/// How much of the app's tests a test starts or ends: which `all` hooks
/// play around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    /// Neither: tests of its file come before it (or after it) on the app.
    Neither,
    /// Its file's tests on the app: its file's `all` hooks and its imports'.
    File,
    /// The app's whole run: the global file's too.
    Run,
}

impl Span {
    /// Whether `hook`, an `all` one, plays at this edge.
    fn covers(self, hook: &Hook) -> bool {
        match self {
            Span::Neither => false,
            Span::File => !hook.global,
            Span::Run => true,
        }
    }
}

/// Where a test is among the tests its app plays, for the `all` hooks.
pub struct Around<'a> {
    /// The tests it's the first of: its before all blocks play first.
    pub first: Span,
    /// Asked once its test and after each blocks have played: the tests it's
    /// the last of, whose after all blocks play then.
    pub last: &'a mut dyn FnMut() -> Span,
    /// A before all block that failed on the app earlier, which this test
    /// can't play without: why it doesn't.
    pub broken: Option<Problem>,
    /// Set when a before all block fails in this test: whether it's the
    /// global file's, and why the tests after it don't play.
    pub broke: Option<(bool, Problem)>,
    /// Set once the hooks around the test began: the app answered.
    pub played: bool,
    /// The values the before all blocks set on the app, for the tests after
    /// them there: given to the next test on the app.
    pub kept: Kept,
}

impl Around<'_> {
    /// A test on an app of its own: the first and last of everything.
    pub fn alone(last: &mut dyn FnMut() -> Span) -> Around<'_> {
        Around { first: Span::Run, last, broken: None, broke: None, played: false, kept: Kept::default() }
    }
}

/// The variables the before all blocks played on an app left: the global
/// file's, for the app's whole run, and those of the file playing.
#[derive(Clone, Debug, Default)]
pub struct Kept {
    global: HashMap<String, Held>,
    file: HashMap<String, Held>,
}

impl Kept {
    /// Every value, as a test starts with them.
    fn all(&self) -> HashMap<String, Held> {
        self.global.iter().chain(&self.file).map(|(name, value)| (name.clone(), value.clone())).collect()
    }

    /// Keeps what a before all block left in `vars`: the global file's
    /// as the run's, another's as its file's.
    fn keep(&mut self, global: bool, vars: &HashMap<String, Held>) {
        if global {
            self.global = vars.clone();
        } else {
            self.file = vars
                .iter()
                .filter(|(name, _)| !self.global.contains_key(*name))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
        }
    }
}

/// Plays one test through an app's server, inside its hooks. `dir` gets what
/// its steps save, `out` (the run folder) what Slate saves by itself, in
/// `captures/`.
pub fn play<W: Write>(
    client: &Client,
    test: &Test,
    dir: &Path,
    out: &Path,
    options: &Options,
    reporter: &mut Reporter<'_, W>,
    around: &mut Around<'_>,
) -> TestReport {
    let started = Instant::now();
    let mut report = test.report();
    reporter.test_start(&report);
    let mut recorder = Recorder::new(client.clone(), options.ffmpeg.clone());
    let captures = out.join("captures");
    // Time spent paused at a breakpoint isn't the test's.
    let mut paused = Duration::ZERO;
    match prepare(client, test, dir) {
        Err(problem) => report.fail(problem, None),
        Ok((info, refused)) => {
            report.app = Some(info.describe());
            let baselines = Baselines::of(&test.path, &info, options.update_baselines);
            if options.record && refused.is_none() {
                let path = captures.join(format!("{}.{}", test.name, options.encoding.extension()));
                if let Err(problem) = recorder.start(&test.name, path, options.encoding) {
                    report.warnings.push(format!("not recorded: {problem}"));
                }
            }
            // Steps go in the report as they play: a block's or a function's
            // lines as many times as they do. A test the app can't play has
            // them all, skipped but for the one it can't.
            match &refused {
                None => report.steps.clear(),
                Some((index, problem)) => {
                    if let Some(step) = report.steps.get_mut(index - 1) {
                        step.status = problem.status();
                        step.problem = Some(problem.clone());
                    }
                    report.fail(problem.clone(), Some(*index));
                }
            }
            let mut player = Player {
                client: client.clone(),
                info: &info,
                test,
                dir,
                out,
                options,
                baselines: &baselines,
                recorder: &mut recorder,
                scope: Scope::new(options.seed, &test.name, &test.path).hiding(&options.secrets),
                kept: HashMap::new(),
                returned: None,
                report: &mut report,
                reporter,
                context: Vec::new(),
                deadlines: Vec::new(),
                names: Vec::new(),
                from: None,
                paused: Duration::ZERO,
                befores: test.checks_states().then(Befores::default),
                settle: options.settle.is_some(),
                unsettled: Vec::new(),
            };
            if let Some((var, value)) = &test.row {
                player.scope.set(var, value.clone());
            }
            if let Some(walk) = &options.walk {
                walk.see(client, &format!("at the start of {}", test.name));
            }
            let stopped = player.around(around, refused.is_none());
            paused = player.paused;
            // A test that ends mid-drag lets go, so the next starts clean.
            if let Some(warning) = remote::let_go(client) {
                player.report.warnings.push(warning);
            }
            if let Some(warning) = unsettled(&player.unsettled) {
                player.report.warnings.push(warning);
            }
            if let Some(befores) = player.befores.take() {
                let folders = Folders { dir, out };
                befores.finish(client, folders, &mut player.report.steps, &mut player.report.warnings);
                // A node can be named by a value the test keeps secret.
                for change in player.report.steps.iter_mut().flat_map(|step| &mut step.changes) {
                    change.node = player.scope.masked(&change.node);
                }
            }
            if stopped {
                report.status = Status::Skipped;
                report.warnings.push("stopped by the debugger".into());
            }
        }
    }
    report.duration_ms = millis(started.elapsed().saturating_sub(paused));
    report.settle_ms = report.steps.iter().filter_map(|step| step.settle_ms).sum();
    for step in report.steps.iter().filter(|step| step.status == Status::Skipped) {
        reporter.step(&test.name, step);
    }
    capture(client, &mut report, &captures, out, options.shots);
    if !recorder.is_empty() {
        for (name, saved) in recorder.finish() {
            match saved {
                Ok(path) => report.saved.push(Saved::new(SavedKind::Video, out, &path)),
                Err(problem) => report.warnings.push(format!("recording {name:?} not saved: {problem}")),
            }
        }
    }
    reporter.test_end(&report);
    report
}

impl Test {
    /// Whether a line of this test, of a function it can call or of a hook
    /// it plays in starts on `breakpoint`.
    fn plays(&self, breakpoint: &Breakpoint) -> bool {
        fn has(lines: &[Line], at: usize) -> bool {
            lines
                .iter()
                .any(|line| line.line == at || matches!(line.item.inner(), Item::Block { lines, .. } if has(lines, at)))
        }
        let file = |path: &Path| std::fs::canonicalize(path).ok();
        let at = file(&breakpoint.file);
        let here = file(&self.path) == at;
        let mine = |from: &Option<Arc<Imported>>| match from {
            Some(from) => file(Path::new(&from.file)) == at,
            None => here,
        };
        (here && has(&self.lines, breakpoint.line))
            || self.functions.values().any(|function| mine(&function.from) && has(&function.lines, breakpoint.line))
            || self.hooks.iter().any(|hook| mine(&hook.from) && has(&hook.lines, breakpoint.line))
    }
}

/// How a test ended, as its after each blocks see it.
fn status_text(status: Status) -> &'static str {
    match status {
        Status::Passed => "passed",
        Status::Failed => "failed",
        Status::Error => "error",
        Status::Skipped => "skipped",
    }
}

/// `the before each block (line 3)`, or `global.slate's before each block
/// (line 3)` from a file the test's imports.
fn hook_name(hook: &Hook) -> String {
    match &hook.from {
        Some(from) => format!("{}'s {} block (line {})", from.file, hook.when.as_str(), hook.line),
        None => format!("the {} block (line {})", hook.when.as_str(), hook.line),
    }
}

/// A line that failed, and the step of the report it failed on.
struct Fail {
    problem: Problem,
    step: Option<usize>,
    /// The debugger stopped the run: nothing failed.
    stopped: bool,
}

impl Fail {
    fn new(problem: Problem, step: Option<usize>) -> Self {
        Self { problem, step, stopped: false }
    }
}

/// Whether a line is an `on error` block, which plays only on a failure.
fn is_handler(line: &Line) -> bool {
    matches!(line.item, Item::Block { flow: Flow::OnError, .. })
}

/// How long `ms` milliseconds read: `5s`, `1.5s`.
fn seconds(ms: u64) -> String {
    format!("{}s", Duration::from_millis(ms).as_secs_f64())
}

/// A test as it plays: its lines, blocks and calls, each step told as it
/// ends.
struct Player<'p, 'r, W: Write> {
    /// The app's server, its requests on the window the `in window` block
    /// playing names, or on the main window.
    client: Client,
    /// What the app's server does, from `GET /info`.
    info: &'p Info,
    test: &'p Test,
    dir: &'p Path,
    out: &'p Path,
    options: &'p Options,
    baselines: &'p Baselines,
    recorder: &'p mut Recorder,
    scope: Scope,
    /// The before all blocks' values: the test and its hooks start with them.
    kept: HashMap<String, Held>,
    /// Set by a `return` playing: the function's value, or none for a bare
    /// `return`. The lines playing stop until the call takes it.
    returned: Option<Option<Held>>,
    report: &'p mut TestReport,
    reporter: &'p mut Reporter<'r, W>,
    /// Where the lines playing are, put before each step: `try 2/3 › `.
    context: Vec<String>,
    /// The timeouts the lines playing are in: when each runs out, its line
    /// (`line 3`, or `line 3 of helpers.slate`) and its milliseconds.
    deadlines: Vec<(Instant, String, u64)>,
    /// The functions and names of the lines playing, outermost first.
    names: Vec<Name>,
    /// The file the lines playing are in, when it's one the test's file
    /// imports: a function's from there.
    from: Option<Arc<Imported>>,
    /// How long the debugger has held the test.
    paused: Duration,
    /// The app before each step that acted on it, for a state check to
    /// compare the node's area with: kept only in a test that checks a
    /// state.
    befores: Option<Befores>,
    /// Whether steps that act wait for the app to be idle after them: the
    /// run's setting, until a `settle` line says otherwise.
    settle: bool,
    /// The steps that acted and that the app wasn't idle after, with why.
    unsettled: Vec<(usize, String)>,
}

impl<W: Write> Player<'_, '_, W> {
    /// The file the lines playing are in, as reports name it.
    fn file(&self) -> &str {
        self.from.as_ref().map_or(&self.test.file, |from| &from.file)
    }

    fn path(&self) -> &Path {
        self.from.as_ref().map_or(&self.test.path, |from| Path::new(&from.file))
    }

    /// `line 3`, or `line 3 of helpers.slate` in a file the test's imports.
    fn place(&self, line: usize) -> String {
        match &self.from {
            Some(from) => format!("line {line} of {}", from.file),
            None => format!("line {line}"),
        }
    }

    /// A step of the report for `line` of the file playing.
    fn step_report(&self, index: usize, step: String, line: &Line, status: Status) -> StepReport {
        let mut report = StepReport::new(index, step, Some(line.line), status);
        report.file = self.from.as_ref().map(|from| from.file.clone());
        report
    }

    /// Plays `lines`, and the `on error` block among them when one fails.
    /// A failure says which of `lines` failed.
    fn lines(&mut self, lines: &[Line]) -> Result<(), (usize, Fail)> {
        let handler = lines.iter().find(|line| is_handler(line));
        for (index, line) in lines.iter().enumerate() {
            if is_handler(line) {
                continue;
            }
            // The lines a line of the file made (`type ... into` is two) stop
            // once, at the first.
            let first = index == 0 || lines[index - 1].line != line.line;
            let played = if first { self.pause(line) } else { Ok(()) };
            if let Err(fail) = played.and_then(|()| self.line(line)) {
                if fail.stopped {
                    return Err((index, fail));
                }
                if let Some(Line { item: Item::Block { lines: handled, .. }, line: at }) = handler {
                    // The handler runs whatever time is left.
                    let deadlines = std::mem::take(&mut self.deadlines);
                    let handled = self.within("on error › ".into(), handled);
                    self.deadlines = deadlines;
                    if let Err(also) = handled
                        && !also.stopped
                    {
                        self.report
                            .warnings
                            .push(format!("the on error block on line {at} failed too: {}", also.problem.message));
                    }
                }
                return Err((index, fail));
            }
            if self.returned.is_some() {
                break;
            }
        }
        Ok(())
    }

    /// Plays the test inside its hooks: the before all blocks when it's the
    /// app's first of their tests, the before each blocks, its lines, the
    /// after each blocks (whatever happened) and the after all blocks when
    /// it's the app's last. A failure is the test's; one after another is a
    /// warning. Whether the debugger stopped it.
    fn around(&mut self, around: &mut Around<'_>, playable: bool) -> bool {
        around.played = true;
        let test = self.test;
        let hooks = test.hooks.clone();
        let of = |when: When| hooks.iter().filter(move |hook| hook.when == when);
        // The tests before it on the app set what's still theirs.
        match around.first {
            Span::Run => around.kept = Kept::default(),
            Span::File => around.kept.file.clear(),
            Span::Neither => {}
        }
        self.kept = around.kept.all();
        // Whether no before all failed on the app. A test the app can't play
        // is in the report already: only the all blocks play around it.
        let mut ready = true;
        if let Some(problem) = around.broken.clone() {
            if playable {
                self.report.fail(problem, None);
            }
            ready = false;
        }
        if ready {
            for hook in of(When::BeforeAll).filter(|hook| around.first.covers(hook)) {
                let played = self.hook(hook);
                if played.is_ok() {
                    around.kept.keep(hook.global, &self.kept);
                }
                if let Err(fail) = played {
                    if fail.stopped {
                        return true;
                    }
                    let message =
                        format!("not played: {} failed in {:?}: {}", hook_name(hook), test.name, fail.problem.message);
                    let problem = match fail.problem.status() {
                        Status::Failed => Problem::failure(message),
                        _ => Problem::error(message),
                    };
                    around.broke = Some((hook.global, problem));
                    if playable {
                        self.report.fail(fail.problem, fail.step);
                    } else {
                        self.report.warnings.push(format!("{} failed too: {}", hook_name(hook), fail.problem.message));
                    }
                    ready = false;
                    break;
                }
            }
        }
        if ready && playable {
            for (name, value) in &self.kept {
                self.scope.set(name, value.clone());
            }
            // Where the test's lines that didn't play start.
            let mut unplayed = None;
            for hook in of(When::BeforeEach) {
                if let Err(fail) = self.hook(hook) {
                    if fail.stopped {
                        return true;
                    }
                    self.report.fail(fail.problem, fail.step);
                    unplayed = Some(0);
                    break;
                }
            }
            if unplayed.is_none()
                && let Err((index, fail)) = self.lines(&test.lines)
            {
                if fail.stopped {
                    return true;
                }
                self.report.fail(fail.problem, fail.step);
                unplayed = Some(index + 1);
            }
            if let Some(from) = unplayed {
                self.skip(&test.lines[from..]);
            }
            let after: Vec<&Hook> = of(When::AfterEach).collect();
            for hook in after.into_iter().rev() {
                if self.after(hook) {
                    return true;
                }
            }
        } else if playable {
            self.skip(&test.lines);
        }
        let last = (around.last)();
        let after: Vec<&Hook> = of(When::AfterAll).filter(|hook| last.covers(hook)).collect();
        for hook in after.into_iter().rev() {
            if self.after(hook) {
                return true;
            }
        }
        false
    }

    /// The test's lines that didn't play, in the report as skipped.
    fn skip(&mut self, lines: &[Line]) {
        for line in lines.iter().filter(|line| !is_handler(line)) {
            let index = self.report.steps.len() + 1;
            self.report.steps.push(StepReport::new(index, line.item.describe(), Some(line.line), Status::Skipped));
        }
    }

    /// Plays an after block: its failure is the test's when the test hadn't
    /// failed, a warning when it had. Whether the debugger stopped it.
    fn after(&mut self, hook: &Hook) -> bool {
        match self.hook(hook) {
            Ok(()) => false,
            Err(fail) if fail.stopped => true,
            Err(fail) => {
                if self.report.status == Status::Passed {
                    self.report.fail(fail.problem, fail.step);
                } else {
                    self.report.warnings.push(format!("{} failed too: {}", hook_name(hook), fail.problem.message));
                }
                false
            }
        }
    }

    /// Plays a hook's lines with variables of their own: the before all
    /// blocks' values, and an `each` one's `test`, the test's name, file and
    /// tags, and in an after each how it ended, as `status`. What a before
    /// all block leaves is kept, for the tests and hooks after it.
    fn hook(&mut self, hook: &Hook) -> Result<(), Fail> {
        let mut vars = self.kept.clone();
        if hook.when.each() {
            let test = self.test;
            let mut fields = vec![
                ("name".to_owned(), Held::Text(test.name.clone())),
                ("file".to_owned(), Held::Text(test.file.clone())),
                ("tags".to_owned(), Held::List(test.tags.iter().cloned().map(Held::Text).collect())),
            ];
            if hook.when == When::AfterEach {
                fields.push(("status".to_owned(), Held::Text(status_text(self.report.status).to_owned())));
            }
            vars.insert("test".to_owned(), Held::Record(fields));
        }
        let outer = self.scope.swap_vars(vars);
        let file = std::mem::replace(&mut self.from, hook.from.clone());
        let result = self.within(format!("{} › ", hook.when.as_str()), &hook.lines);
        self.from = file;
        let left = self.scope.swap_vars(outer);
        if hook.when == When::BeforeAll && result.is_ok() {
            // A call's hidden variables aren't the tests'.
            self.kept = left.into_iter().filter(|(name, _)| !name.starts_with('$')).collect();
        }
        result
    }

    /// Plays `lines` with `context` before each of their steps.
    fn within(&mut self, context: String, lines: &[Line]) -> Result<(), Fail> {
        self.context.push(context);
        let result = self.lines(lines);
        self.context.pop();
        result.map_err(|(_, fail)| fail)
    }

    fn line(&mut self, line: &Line) -> Result<(), Fail> {
        let outer = self.names.len();
        for name in self.names_of(line) {
            self.names.push(name);
        }
        let result = match &line.item {
            Item::Call { name, args, code, bind } => self.call(line, name, args, code, bind.as_deref()),
            Item::Return { value, .. } => self.give(line, value.as_ref()),
            Item::Block { flow, lines, .. } => self.block(line, flow, lines),
            Item::Fill { holes, item }
                if matches!(**item, Item::Call { .. } | Item::Block { .. } | Item::Return { .. }) =>
            {
                match self.filled(holes, item) {
                    Ok(item) => self.line(&Line { item, line: line.line }),
                    Err(problem) => Err(self.failed(line, problem)),
                }
            }
            _ => self.leaf(line),
        };
        self.names.truncate(outer);
        result
    }

    /// What `line` names that the lines it's in don't: the function it calls
    /// and the screens, fields and aliases written on it.
    fn names_of(&self, line: &Line) -> Vec<Name> {
        let called = match &line.item {
            Item::Call { name, .. } => self.test.functions.get(name).map(|function| Name {
                name: name.clone(),
                kind: NameKind::Function,
                line: function.line,
                file: function.from.as_ref().map(|from| from.file.clone()),
                selector: None,
            }),
            _ => None,
        };
        let names = self.from.as_ref().map_or(&*self.test.names, |from| &from.names);
        let written = names.get(&line.line).into_iter().flatten().cloned().map(|mut name| {
            // A name the file playing imports says so; one it defines needs not.
            if name.file.is_none() {
                name.file = self.from.as_ref().map(|from| from.file.clone());
            }
            name
        });
        called.into_iter().chain(written).filter(|name| !self.names.contains(name)).collect()
    }

    /// Holds the test before `line` when the debugger says to, until it says
    /// to go on.
    fn pause(&mut self, line: &Line) -> Result<(), Fail> {
        let options = self.options;
        let Some(debugger) = &options.debug else {
            return Ok(());
        };
        // A step with its own `timeout` is a block of one line: stop at the step.
        if let Item::Block { flow, lines, .. } = &line.item
            && *flow != Flow::If
            && lines.first().is_some_and(|inner| inner.line == line.line)
        {
            return Ok(());
        }
        let stopped = debugger.stopped();
        let reason = debugger.stops_at(self.path(), line.line);
        if !stopped && reason.is_none() {
            return Ok(());
        }
        let mut resolved = self.names.clone();
        resolved.extend(self.names_of(line));
        let step = self.described(&line.item);
        if let (false, Some(reason)) = (stopped, reason) {
            self.reporter.debug_event(json!({
                "event": "paused",
                "reason": reason,
                "test": self.test.name,
                "file": self.file(),
                "line": line.line,
                "step": step,
                "resolved": resolved,
            }));
            let held = Instant::now();
            let command = loop {
                match debugger.command() {
                    Ok(command) => break command,
                    Err(problem) => self.reporter.debug_event(json!({"event": "error", "message": problem})),
                }
            };
            let waited = held.elapsed();
            self.paused += waited;
            for (at, ..) in &mut self.deadlines {
                *at += waited;
            }
            if command != Command::Stop {
                return Ok(());
            }
        }
        let index = self.report.steps.len() + 1;
        let mut skipped = self.step_report(index, step, line, Status::Skipped);
        skipped.resolved = resolved;
        self.report.steps.push(skipped);
        Err(Fail { problem: Problem::error("stopped by the debugger"), step: None, stopped: true })
    }

    /// A step for `line` that failed before anything played: a call's
    /// arguments or a for's list that didn't work out.
    fn failed(&mut self, line: &Line, mut problem: Problem) -> Fail {
        let index = self.report.steps.len() + 1;
        let mut step = self.step_report(index, self.described(&line.item), line, problem.status());
        problem.redact(&|text| self.scope.masked(text));
        step.problem = Some(problem.clone());
        step.resolved = self.names.clone();
        step.redact(&|text| self.scope.masked(text));
        self.reporter.step(&self.test.name, &step);
        self.report.steps.push(step);
        Fail::new(problem, Some(index))
    }

    fn described(&self, item: &Item) -> String {
        format!("{}{}", self.context.concat(), item.describe())
    }

    /// `item` with the values of its `${…}`, each worked out in the test's
    /// scope as text.
    fn filled(&mut self, holes: &[Hole], item: &Item) -> Result<Item, Problem> {
        let mut values = Values::default();
        for hole in holes {
            let value = self.eval(&hole.path).and_then(|value| value.text()).map_err(|mut problem| {
                problem.message = format!("{}: {}", hole.written(), problem.message);
                problem
            })?;
            values.add(hole, value);
        }
        item.filled(&values).map_err(Problem::error)
    }

    /// Works out a value in the test's scope.
    fn eval(&mut self, expr: &Expr) -> Result<Held, Problem> {
        let client = &self.client.clone();
        let mut tree = || Ok(client.tree()?.tree());
        self.scope.eval(expr, &mut tree)
    }

    /// A `return` playing: the function's lines stop, and its call takes the
    /// value.
    fn give(&mut self, line: &Line, value: Option<&Expr>) -> Result<(), Fail> {
        let value = match value.map(|expr| self.eval(expr)).transpose() {
            Ok(value) => value,
            Err(problem) => return Err(self.failed(line, problem)),
        };
        self.returned = Some(value);
        Ok(())
    }

    fn call(&mut self, line: &Line, name: &str, args: &[Expr], code: &str, bind: Option<&str>) -> Result<(), Fail> {
        let test = self.test;
        let Some(function) = test.functions.get(name) else {
            return Err(self.failed(line, Problem::error(format!("{name} isn't a function of {}", test.file))));
        };
        // The arguments are the caller's values; the defaults the function's.
        let mut values = Vec::new();
        for arg in args {
            match self.eval(arg) {
                Ok(value) => values.push(value),
                Err(problem) => return Err(self.failed(line, problem)),
            }
        }
        let caller = self.scope.swap_vars(Default::default());
        let mut values = values.into_iter();
        let mut bound = Ok(());
        for param in &function.params {
            let value = match (values.next(), &param.default) {
                (Some(value), _) => Ok(value),
                (None, Some(default)) => self.eval(default),
                (None, None) => Err(Problem::error(format!("{name} has no value for {}", param.name))),
            };
            match value {
                Ok(value) => self.scope.set(&param.name, value),
                Err(problem) => {
                    bound = Err(problem);
                    break;
                }
            }
        }
        let result = match bound {
            Ok(()) => {
                // Its lines are its own file's.
                let caller_file = std::mem::replace(&mut self.from, function.from.clone());
                self.returned = None;
                let result = self.within(format!("{code} › "), &function.lines);
                self.from = caller_file;
                result
            }
            Err(problem) => {
                self.scope.swap_vars(caller);
                return Err(self.failed(line, problem));
            }
        };
        self.scope.swap_vars(caller);
        let returned = self.returned.take();
        result?;
        if let Some(var) = bind {
            match returned.flatten() {
                Some(value) => self.scope.set(var, value),
                None => {
                    return Err(self.failed(
                        line,
                        Problem::error(format!("{name} returned nothing, so there's no value for {var}")),
                    ));
                }
            }
        }
        Ok(())
    }

    fn block(&mut self, line: &Line, flow: &Flow, lines: &[Line]) -> Result<(), Fail> {
        match flow {
            Flow::For { var, over } => {
                let items = match self.items(over) {
                    Ok(items) => items,
                    Err(problem) => return Err(self.failed(line, problem)),
                };
                for item in items {
                    let context = format!("for {var} = {} › ", item.show());
                    self.scope.set(var, item);
                    self.within(context, lines)?;
                    if self.returned.is_some() {
                        break;
                    }
                }
                Ok(())
            }
            Flow::Retry(times) => {
                let tries = times + 1;
                for attempt in 1..=tries {
                    match self.within(format!("try {attempt}/{tries} › "), lines) {
                        Ok(()) => return Ok(()),
                        Err(fail) if fail.stopped || fail.problem.status() == Status::Error || attempt == tries => {
                            return Err(fail);
                        }
                        Err(fail) => self.report.warnings.push(format!(
                            "{}: try {attempt} of {tries} failed, so it tried again: {}",
                            self.place(line.line),
                            fail.problem.message
                        )),
                    }
                }
                Ok(())
            }
            Flow::Timeout(ms) => {
                self.deadlines.push((Instant::now() + Duration::from_millis(*ms), self.place(line.line), *ms));
                let result = self.lines(lines).map_err(|(_, fail)| fail);
                self.deadlines.pop();
                result
            }
            Flow::Precondition => {
                let part = |flow: Flow| {
                    lines.iter().find_map(|line| match &line.item {
                        Item::Block { flow: found, lines, .. } if *found == flow => Some(lines.as_slice()),
                        _ => None,
                    })
                };
                let (check, setup) = (part(Flow::Check).unwrap_or_default(), part(Flow::Setup).unwrap_or_default());
                match self.within("precondition check › ".into(), check) {
                    Ok(()) => Ok(()),
                    Err(fail) if fail.stopped || fail.problem.status() == Status::Error => Err(fail),
                    Err(fail) => {
                        self.report.warnings.push(format!(
                            "{}: the precondition's check failed, so its setup ran: {}",
                            self.place(line.line),
                            fail.problem.message
                        ));
                        self.within("precondition setup › ".into(), setup)?;
                        self.within("precondition check again › ".into(), check)
                    }
                }
            }
            // Played by the lines they're in.
            Flow::OnError => Ok(()),
            Flow::Check | Flow::Setup => self.lines(lines).map_err(|(_, fail)| fail),
            // Its lines are its branches: the first that holds plays, its
            // steps told as `if #banner is visible › tap #close`.
            Flow::If => {
                for branch in lines {
                    // The first is on the if's line, which paused already.
                    if branch.line != line.line {
                        self.pause(branch)?;
                    }
                    let filled;
                    let item = match &branch.item {
                        Item::Fill { holes, item } => match self.filled(holes, item) {
                            Ok(item) => {
                                filled = item;
                                &filled
                            }
                            Err(problem) => return Err(self.failed(branch, problem)),
                        },
                        item => item,
                    };
                    let Item::Block { flow: Flow::Branch(guard), code, lines: inner } = item else {
                        continue;
                    };
                    let outer = self.names.len();
                    let names = self.names_of(branch);
                    self.names.extend(names);
                    let holds = match guard.as_ref().map_or(Ok(true), |guard| self.holds(guard)) {
                        Ok(holds) => holds,
                        Err(problem) => {
                            let fail = self.failed(branch, problem);
                            self.names.truncate(outer);
                            return Err(fail);
                        }
                    };
                    let result = if holds { Some(self.within(format!("{code} › "), inner)) } else { None };
                    self.names.truncate(outer);
                    if let Some(result) = result {
                        return result;
                    }
                }
                Ok(())
            }
            // Played by its if.
            Flow::Branch(_) => self.lines(lines).map_err(|(_, fail)| fail),
            // Its lines play with every request naming the window: their
            // selectors, trees, shots and compares are of it.
            Flow::Window(window) => {
                let inner = self.client.in_window(window);
                let outer = std::mem::replace(&mut self.client, inner);
                let result = self.within(format!("in window {window:?} › "), lines);
                self.client = outer;
                result
            }
        }
    }

    /// Whether an `if`'s guard holds. A check reads the tree once, or with
    /// `within` again until it holds or that runs out (or the timeouts it's
    /// in do); one that doesn't hold is no, not a failure. A value that
    /// can't be worked out (a wrong kind, a shell command that fails) is.
    fn holds(&mut self, guard: &Guard) -> Result<bool, Problem> {
        /// How often a check with `within` reads the tree again.
        const POLL: Duration = Duration::from_millis(250);
        if let Some(problem) = self.overdue() {
            return Err(problem);
        }
        let within = match (guard.within, self.left()) {
            (Some(within), Some(left)) => within.min(left),
            (within, _) => within.unwrap_or(0),
        };
        let deadline = Instant::now() + Duration::from_millis(within);
        let client = &self.client.clone();
        let mut tree = || Ok(client.tree()?.tree());
        loop {
            let (holds, reads_tree) = match &guard.ask {
                Ask::Node(check) => (remote::look(client, check)?.is_ok(), true),
                Ask::Value(cond) => (self.scope.test(cond, &mut tree)?, cond.reads_tree()),
            };
            let now = Instant::now();
            if holds || !reads_tree || now >= deadline {
                return Ok(holds);
            }
            std::thread::sleep(POLL.min(deadline - now));
        }
    }

    /// What a `for` goes over.
    fn items(&mut self, over: &Over) -> Result<Vec<Held>, Problem> {
        items(over, "a for goes", &mut |expr| self.eval(expr))
    }

    /// The timeout that ran out, of the blocks the lines playing are in.
    fn overdue(&self) -> Option<Problem> {
        let now = Instant::now();
        self.deadlines
            .iter()
            .find(|(at, ..)| now >= *at)
            .map(|(_, line, ms)| Problem::failure(format!("took longer than the {} timeout on {line}", seconds(*ms))))
    }

    /// The milliseconds left of the timeouts the lines playing are in.
    fn left(&self) -> Option<u64> {
        let now = Instant::now();
        self.deadlines.iter().map(|(at, ..)| millis(at.saturating_duration_since(now))).min()
    }

    /// A step, or a recording's or value line: played and told.
    fn leaf(&mut self, line: &Line) -> Result<(), Fail> {
        let index = self.report.steps.len() + 1;
        let started = Instant::now();
        // A line with `${…}` plays with the values in, and says it so.
        let filled;
        let (item, unfilled) = match &line.item {
            Item::Fill { holes, item } => match self.filled(holes, item) {
                Ok(item) => {
                    filled = item;
                    (&filled, None)
                }
                Err(problem) => (&line.item, Some(problem)),
            },
            item => (item, None),
        };
        let mut described = self.described(item);
        // What a step that failed saved, for the report to show.
        let mut kept = Vec::new();
        let client = &self.client.clone();
        let (info, dir, options) = (self.info, self.dir, self.options);
        let left = self.left();
        // Whether a step that acts played: the app settles after it.
        let mut acted = false;
        // Whether it closed a window, which then can't say it's idle.
        let mut closed = false;
        // Past a timeout, or a value that didn't fill, it doesn't play.
        let result = match (self.overdue().or(unfilled), item) {
            (Some(problem), _) => Err(problem),
            (None, Item::Step(Step::Compare(compare))) => {
                let done = visual::compare(client, compare, self.baselines, dir);
                self.report.warnings.extend(done.note);
                match done.problem {
                    None => Ok(done.saved),
                    Some(problem) => {
                        kept = done.saved;
                        Err(problem)
                    }
                }
            }
            (None, Item::Step(step)) => {
                let step = capped(&sent(step, self.path()), left);
                self.before(&step, line, index);
                let name = format!("step-{index}");
                let judged = match (&step, &self.befores) {
                    (Step::Expect(check), Some(befores)) if check.tree_state().is_some() => {
                        Some(tell::expect(client, befores, check, dir, &name))
                    }
                    (Step::Until(until), Some(befores)) if until.check().tree_state().is_some() => {
                        Some(tell::wait(client, befores, until, dir, &name))
                    }
                    _ => None,
                };
                match judged {
                    Some(Judged { saved, problem, tree_only, pair }) => {
                        if let (Some(befores), Some(pair)) = (&mut self.befores, pair) {
                            befores.failed(pair, index);
                        }
                        if tree_only {
                            described = format!("{described} → tree only");
                        }
                        match problem {
                            None => Ok(saved),
                            Some(problem) => {
                                kept = saved;
                                Err(problem)
                            }
                        }
                    }
                    None => {
                        acted = step.acts();
                        closed = matches!(step, Step::CloseWindow(_));
                        remote::play_step(client, info, &step, dir).map_err(|problem| problem.of_step(&step))
                    }
                }
            }
            (None, Item::Record { name, encoding }) => {
                let encoding = encoding.unwrap_or(options.encoding);
                let path = dir.join(format!("{name}.{}", encoding.extension()));
                self.recorder.start(name, path, encoding).map(|()| Vec::new())
            }
            (None, Item::StopRecord(name)) => {
                self.recorder.stop(name);
                Ok(Vec::new())
            }
            (None, Item::Settle(on)) => {
                self.settle = *on;
                Ok(Vec::new())
            }
            (None, Item::Value(eval)) => {
                let mut tree = || Ok(client.tree()?.tree());
                let statement = match (&eval.statement, left) {
                    (Statement::Expect { cond, within: Some(within) }, Some(left)) => {
                        Statement::Expect { cond: cond.clone(), within: Some((*within).min(left)) }
                    }
                    (statement, _) => statement.clone(),
                };
                match self.scope.run(&statement, &eval.code, &mut tree) {
                    Ok(Done::Shown(shown)) => {
                        if let Some(shown) = shown {
                            described = format!("{described} → {shown}");
                        }
                        Ok(Vec::new())
                    }
                    Ok(Done::Play(step, shown)) => {
                        described = format!("{described} → {shown}");
                        self.before(&step, line, index);
                        acted = step.acts();
                        closed = matches!(*step, Step::CloseWindow(_));
                        remote::play_step(client, info, &step, dir)
                    }
                    Ok(Done::Save { name, contents, shown }) => {
                        described = format!("{described} → {shown}");
                        let path = dir.join(&name);
                        std::fs::write(&path, contents)
                            .map(|()| vec![(SavedKind::Data, path.clone())])
                            .map_err(|error| Problem::error(format!("saving {}: {error}", path.display())))
                    }
                    Err(problem) => Err(problem),
                }
            }
            (None, Item::Call { .. } | Item::Block { .. } | Item::Return { .. } | Item::Fill { .. }) => {
                unreachable!("played by line()")
            }
        };
        // A step that ends past a timeout fails it.
        let result = match (result, self.overdue()) {
            (Ok(_), Some(problem)) => Err(problem),
            (result, _) => result,
        };
        let settled = match (&result, acted) {
            (Ok(_), true) => self.settle_after(index, closed),
            _ => None,
        };
        let out = self.out;
        let mut step = self.step_report(index, described, line, Status::Passed);
        step.duration_ms = Some(millis(started.elapsed()));
        step.settle_ms = settled;
        step.resolved = self.names.clone();
        let failed = match result {
            Ok(saved) => {
                step.saved = saved.iter().map(|(kind, path)| Saved::new(*kind, out, path)).collect();
                None
            }
            Err(mut problem) => {
                // What an `http` request sent or got that's secret stays out.
                problem.redact(&|text| self.scope.masked(text));
                step.saved = kept.iter().map(|(kind, path)| Saved::new(*kind, out, path)).collect();
                step.status = problem.status();
                step.problem = Some(problem.clone());
                Some(problem)
            }
        };
        step.redact(&|text| self.scope.masked(text));
        self.reporter.step(&self.test.name, &step);
        if let Some(walk) = &options.walk {
            walk.see(client, &format!("after {}:{} {}", self.file(), line.line, step.step));
        }
        self.report.steps.push(step);
        match failed {
            None => Ok(()),
            Some(problem) => Err(Fail::new(problem, Some(index))),
        }
    }
}

impl<W: Write> Player<'_, '_, W> {
    /// Waits for the app to be idle after step `index`, which acted, when the
    /// test settles and the app's server says when it's idle: for the run's
    /// settle timeout at most, and no longer than the timeouts the step is
    /// in. The step did what it does, so an app still busy then doesn't fail
    /// it: it's kept for a warning, and the next step plays. After a step
    /// that closed a window, the main window answers. Gives how long it
    /// waited, or none when it didn't.
    fn settle_after(&mut self, index: usize, closed: bool) -> Option<u64> {
        let timeout = self.options.settle.filter(|_| self.settle && self.info.idle)?;
        let timeout = self.left().map_or(timeout, |left| timeout.min(left));
        if timeout == 0 {
            return None;
        }
        let started = Instant::now();
        let client = if closed { self.client.in_main() } else { self.client.clone() };
        if let Err(problem) = remote::wait_for_idle(&client, timeout) {
            let why = problem.message.strip_suffix(" (timeout)").unwrap_or(&problem.message).to_owned();
            self.unsettled.push((index, why));
        }
        Some(millis(started.elapsed()))
    }

    /// Keeps the app as it is just before `step`, when it acts and the test
    /// checks a state ([`Befores::take`]).
    fn before(&mut self, step: &Step, line: &Line, index: usize) {
        if !step.acts() {
            return;
        }
        let place = self.place(line.line);
        if let Some(befores) = &mut self.befores {
            let folders = Folders { dir: self.dir, out: self.out };
            befores.take(&self.client, self.info, step, place, index, folders);
        }
    }
}

/// The warning for the steps the app wasn't idle after, `(step, why)`:
/// those with the same why told together, in the order they played.
fn unsettled(steps: &[(usize, String)]) -> Option<String> {
    let mut whys: Vec<(&str, Vec<usize>)> = Vec::new();
    for (index, why) in steps {
        match whys.iter_mut().find(|(seen, _)| seen == why) {
            Some((_, indexes)) => indexes.push(*index),
            None => whys.push((why, vec![*index])),
        }
    }
    let told: Vec<String> = whys
        .iter()
        .map(|(why, indexes)| {
            let names: Vec<String> = indexes.iter().map(ToString::to_string).collect();
            let steps = match names.split_last() {
                Some((last, [])) => format!("step {last}"),
                Some((last, rest)) => format!("steps {} and {last}", rest.join(", ")),
                None => unreachable!("a why has a step"),
            };
            format!("{steps}: {why}")
        })
        .collect();
    (!told.is_empty()).then(|| {
        format!(
            "the app wasn't idle after {}; the next step played anyway (settle off stops the wait)",
            told.join("; ")
        )
    })
}

/// A step that waits, waiting no longer than the `left` milliseconds of the
/// timeouts it's in.
fn capped(step: &Step, left: Option<u64>) -> Step {
    let Some(left) = left else {
        return step.clone();
    };
    let mut step = step.clone();
    match &mut step {
        Step::Until(until) => until.timeout = until.timeout.min(left),
        Step::Idle(idle) => idle.timeout = idle.timeout.min(left),
        Step::WaitForWindow(wait) => wait.timeout = wait.timeout.min(left),
        Step::Scroll(scroll) if scroll.until.is_some() => scroll.timeout = scroll.timeout.min(left),
        _ => {}
    }
    step
}

/// A step as it goes to the server: the files a `drop` names, and the skip
/// file of a `check accessibility`, are named from the folder of the file
/// it's written in, wherever the app runs from.
fn sent(step: &Step, test_file: &Path) -> Step {
    let folder = || {
        let folder = test_file.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf())
    };
    match step {
        Step::Drop(drop) => {
            let folder = folder();
            let mut drop = drop.clone();
            for path in &mut drop.paths {
                *path = folder.join(&*path).to_string_lossy().into_owned();
            }
            Step::Drop(drop)
        }
        Step::Accessibility(Accessibility { skip: Some(skip) }) => {
            Step::Accessibility(Accessibility { skip: Some(folder().join(skip).to_string_lossy().into_owned()) })
        }
        step => step.clone(),
    }
}

/// Before the steps: the app answers, does every act form the steps need,
/// and the folder for what they save is there. Gives which app answered.
fn prepare(client: &Client, test: &Test, dir: &Path) -> Result<(Info, Option<(usize, Problem)>), Problem> {
    let info = client.info().map_err(Problem::from)?;
    std::fs::create_dir_all(dir).map_err(|error| Problem::error(format!("making {}: {error}", dir.display())))?;
    Ok((info.clone(), refused(&info, test, client.touch().is_some()).err()))
}

/// The first of the test's lines with a step the app can't play, and why.
fn refused(info: &Info, test: &Test, touch: bool) -> Result<(), (usize, Problem)> {
    for (index, line) in test.lines.iter().enumerate() {
        if !info.windows
            && let Some(Flow::Window(window)) =
                test.flows(std::slice::from_ref(line)).into_iter().find(|flow| matches!(flow, Flow::Window(_)))
        {
            let problem =
                Problem::error(format!("{} drives one window, so it can't play in window {window:?}", info.server));
            return Err((index + 1, problem));
        }
        // A block's or a called function's steps are its line's.
        for item in test.leaves(std::slice::from_ref(line)) {
            // A value line plays as the step it says, with a value made up
            // here; a line with `${…}` asks the same of the app filled or not.
            let item = item.inner();
            let placeholder = match item {
                Item::Value(Eval { statement: Statement::Type(_), .. }) => Some(Step::Type(String::new())),
                Item::Value(Eval { statement: Statement::Set { node, .. }, .. }) => {
                    Some(Step::SetValue(SetValue { node: node.clone(), value: NodeValue::Number(0.) }))
                }
                _ => None,
            };
            if let Some(step) = placeholder.as_ref().or(match item {
                Item::Step(step) => Some(step),
                _ => None,
            }) {
                remote::check_form(info, step, touch).map_err(|problem| (index + 1, problem))?;
            }
        }
    }
    Ok(())
}

/// The shot Slate takes by itself after a test: when it failed, or after
/// every test with `--shots every`.
fn capture(client: &Client, report: &mut TestReport, captures: &Path, out: &Path, shots: Shots) {
    let failed = report.status != Status::Passed;
    if report.status == Status::Skipped || shots == Shots::Never || (shots == Shots::Failure && !failed) {
        return;
    }
    let path = captures.join(format!("{}-{}.png", report.name, if failed { "failure" } else { "end" }));
    let taken = std::fs::create_dir_all(captures)
        .map_err(|error| format!("making {}: {error}", captures.display()))
        .and_then(|()| remote::shot(client).map_err(|problem| problem.message))
        .and_then(|image| {
            image
                .save_with_format(&path, image::ImageFormat::Png)
                .map_err(|error| format!("writing {}: {error}", path.display()))
        });
    match taken {
        Ok(()) => report.saved.push(Saved::new(SavedKind::Shot, out, &path)),
        // Not worth saying when the app is the problem: the error says that already.
        Err(_) if report.status == Status::Error => {}
        Err(problem) => report.warnings.push(format!("no shot after the failure: {problem}")),
    }
}

/// What plays a run's tests, one test at a time.
enum Worker {
    /// An app's server: a connection's, or an instance's.
    Server {
        client: Client,
        /// Milliseconds to give an app just launched before its first test.
        wait: u64,
    },
    /// An app launched for each test, driven over its server when it
    /// serves, or playing the steps itself when it doesn't.
    Launch(Launch),
}

impl Worker {
    fn play<W: Write>(
        &self,
        test: &Test,
        dir: &Path,
        out: &Path,
        options: &Options,
        reporter: &mut Reporter<'_, W>,
        around: &mut Around<'_>,
    ) -> TestReport {
        match self {
            Worker::Server { client, .. } => play(client, test, dir, out, options, reporter, around),
            // Each test has an app of its own.
            Worker::Launch(launch) => crate::drive::play(launch, test, dir, out, options, reporter),
        }
    }
}

/// Reads a run setting slate.toml gives as text.
fn choice<T: clap::ValueEnum>(set: &Set<String>, key: &str) -> Result<T, Exit> {
    T::from_str(&set.value, true)
        .map_err(|_| Exit::config(format!("{key} = {:?} ({}) isn't one of its choices", set.value, set.from)))
}

/// The tests `--tags`, `--exclude-tags` and `-t` leave: with tags, those
/// with any of them; never those with an excluded tag; with names, those
/// whose name has any of them in it, any case.
fn picked(tests: Vec<Test>, tags: &[String], skip: &[String], names: &[String]) -> Result<Vec<Test>, Exit> {
    let all = tests.len();
    let has = |test: &Test, tags: &[String]| test.tags.iter().any(|tag| tags.contains(tag));
    // A data-driven test's rows go by their own names and the name as written.
    let named = |test: &Test| {
        let name = test.name.to_lowercase();
        let template = test.template.as_deref().map(str::to_lowercase);
        names.is_empty()
            || names
                .iter()
                .map(|part| part.to_lowercase())
                .any(|part| name.contains(&part) || template.as_ref().is_some_and(|template| template.contains(&part)))
    };
    let left: Vec<Test> = tests
        .into_iter()
        .filter(|test| (tags.is_empty() || has(test, tags)) && !has(test, skip) && named(test))
        .collect();
    if left.is_empty() && all > 0 {
        let mut said = Vec::new();
        if !tags.is_empty() {
            said.push(format!("tagged {}", tags.iter().map(|tag| format!("@{tag}")).collect::<Vec<_>>().join(" or ")));
        }
        if !skip.is_empty() {
            said.push(format!("without {}", skip.iter().map(|tag| format!("@{tag}")).collect::<Vec<_>>().join(" or ")));
        }
        if !names.is_empty() {
            said.push(format!(
                "named with {}",
                names.iter().map(|name| format!("{name:?}")).collect::<Vec<_>>().join(" or ")
            ));
        }
        return Err(Exit::config(format!("none of the {all} tests is {}", said.join(" and "))));
    }
    Ok(left)
}

/// The tests a run plays, of those read: picked by their tags first, so a
/// data-driven test's rows are worked out only when it may play (its tags
/// are each row's); then each row made a test, and picked by its name or
/// its test's as written.
fn to_play(
    tests: Vec<Test>,
    tags: &[String],
    skip: &[String],
    names: &[String],
    seed: u64,
    secrets: &[Vars],
) -> Result<Vec<Test>, Exit> {
    let tests = picked(tests, tags, skip, &[])?;
    let mut tests = rows::expand(tests, seed, secrets)?;
    unique(&mut tests);
    picked(tests, tags, skip, names)
}

/// The items a for or a test's rows go over (`what`, said as `a for
/// goes`): a list's, or a range's whole numbers, both ends in.
fn items(over: &Over, what: &str, eval: &mut dyn FnMut(&Expr) -> Result<Held, Problem>) -> Result<Vec<Held>, Problem> {
    match over {
        Over::Value(expr) => match eval(expr)? {
            Held::List(items) => Ok(items),
            other => Err(Problem::error(format!("{what} over a list, not {}", other.show()))),
        },
        Over::Range(low, high) => {
            let whole = |value: Held| match value {
                Held::Number(number) if number.fract() == 0. && number.abs() < 1e15 => Ok(number as i64),
                other => Err(Problem::error(format!("a range goes between whole numbers, not {}", other.show()))),
            };
            let (low, high) = (whole(eval(low)?)?, whole(eval(high)?)?);
            let numbers: Vec<i64> = if low <= high { (low..=high).collect() } else { (high..=low).rev().collect() };
            Ok(numbers.into_iter().map(|number| Held::Number(number as f64)).collect())
        }
    }
}

/// `slate drive`: plays each steps file, and each test of a `.slate` file,
/// as a test, through a connection's server, instances of slate.toml's app
/// or an app it launches for each test, tells the run and writes the run
/// folder. With `--parallel N` the
/// tests are shared out from one queue to N instances (or apps launched at
/// once) and told as one run.
pub fn drive(args: &DriveArgs) -> Result<Code, Exit> {
    drive_with(args, None)
}

/// [`drive`], with `walk` reading each screen and the run told on stderr, so
/// stdout is the walker's.
pub fn drive_with(args: &DriveArgs, walk: Option<Arc<dyn Look>>) -> Result<Code, Exit> {
    drive_in(args, walk, &mut Session::default())
}

/// [`drive_with`], noting the files it reads in `session` and, for
/// `--watch`, leaving the app's instances there for the next run.
pub fn drive_in(args: &DriveArgs, walk: Option<Arc<dyn Look>>, session: &mut Session) -> Result<Code, Exit> {
    let aside = walk.is_some();
    let debugging = !args.break_at.is_empty();
    // A debugger reads the run line by line, and drives one test at a time.
    if debugging && !matches!(args.format, Format::Text | Format::Ndjson) {
        return Err(Exit::config("--break-at tells the run as --format ndjson: leave --format out"));
    }
    if debugging && args.parallel.is_some_and(|count| count > 1) {
        return Err(Exit::config("--break-at plays one test at a time: leave --parallel out"));
    }
    let format = if debugging { Format::Ndjson } else { args.format };
    let flags = args.flags();
    let explicit = args.project.config.as_deref();
    // A connection's app is its own: the folders' files can't disagree on it.
    let folders: &[PathBuf] = if args.to.is_some() { &[] } else { &args.steps };
    // Read first: a file that doesn't read stops the run before anything else.
    let mut fill = RunFill { explicit, flags: &flags, secrets: Vec::new(), watched: &mut session.watched };
    let tests = read_all_with(&args.steps, &mut fill)?;
    let secrets = fill.secrets;
    let failed = args.failed.then(|| Failed::read(&args.out)).transpose()?;
    let seed = args.seed.or_else(|| failed.as_ref()?.seed).unwrap_or_else(values::new_seed);
    let mut tests = to_play(tests, &args.tag, &args.skip_tag, &args.test, seed, &secrets)?;
    if let Some(failed) = &failed {
        if failed.is_empty() {
            let next = if args.watch { "running them all" } else { "nothing to run" };
            eprintln!("slate: no test failed in the last run in {}: {next}", args.out.display());
            if !args.watch {
                return Ok(Code::Pass);
            }
        } else {
            tests.retain(|test| failed.has(&test.file, &test.name));
            if tests.is_empty() {
                return Err(Exit::config(format!(
                    "--failed: none of the {} tests that failed in the last run is among these",
                    failed.len()
                )));
            }
        }
    }
    let debug = debugging
        .then(|| Debugger::new(&args.break_at, Box::new(BufReader::new(std::io::stdin()))))
        .transpose()
        .map_err(Exit::config)?;
    for breakpoint in &args.break_at {
        if !tests.iter().any(|test| test.plays(breakpoint)) {
            eprintln!(
                "slate: no step of the tests to play starts on {}:{}, so it won't pause there",
                breakpoint.file.display(),
                breakpoint.line
            );
        }
    }
    let mut settings = config::settings(explicit, folders, &flags).map_err(Exit::config)?;
    crate::builds::fetch_app(&mut settings.app)?;
    // The environment's record, checked before anything plays.
    let setup = settings.env.as_ref().map(|env| EnvRun::check(env, args.parallel, args.to.as_deref())).transpose()?;
    let provided = setup.as_ref().map_or_else(Provided::nothing, EnvRun::provided);
    let needs: Vec<(&str, &[String])> = tests.iter().map(|test| (test.name.as_str(), test.needs.as_slice())).collect();
    let plan = env::plan(&needs, &provided);
    let total = tests.len();
    let mut slots: Vec<Option<Test>> = tests.into_iter().map(Some).collect();
    let tests: Vec<Test> = plan.play.iter().filter_map(|index| slots[*index].take()).collect();
    let shots: Shots = choice(&settings.shots, "shots")?;
    let video: Video = choice(&settings.video, "video")?;
    let record = settings.record.value;
    let settle = settings.settle.value.then_some(settings.settle_timeout.value);
    let ffmpeg = record::ffmpeg();
    let encoding = video.encoding(ffmpeg.as_deref()).map_err(Exit::config)?;
    let app = settings.app.as_ref().map(|set| &set.value);
    let launch = (args.to.is_none() && !args.app.is_empty()).then(|| Launch {
        app: args.app.clone(),
        size: app.and_then(|app| app.size),
        look: app.map_or_else(Vec::new, |app| app.look.env()),
        wait: settings.wait.value,
        timeout: settings.test.value,
    });
    let count = if debugging || aside { 1 } else { settings.parallel.value.clamp(1, tests.len().max(1)) };
    // Held to the end of the run, or for --watch's next one: an instance's
    // lease, and the app with it when it isn't kept.
    let mut held = None;
    let workers: Vec<Worker> = match (&args.to, launch) {
        (Some(name), _) => {
            let client = remote::connection(name)?;
            // A connection's app has loaded once a --watch has played on it.
            let wait = if session.played { 0 } else { settings.wait.value };
            vec![Worker::Server { client, wait }]
        }
        (None, Some(launch)) => (0..count).map(|_| Worker::Launch(launch.clone())).collect(),
        (None, None) => {
            let app = app.cloned().ok_or_else(|| {
                Exit::config("no app to drive: name one after --, a connection with --to, or app.path in slate.toml")
            })?;
            let keep = app.reuse;
            let want = Want { app, vars: settings.vars.clone(), timeout: Duration::from_millis(settings.launch.value) };
            // Instances left by the last run of a --watch have loaded.
            let warm = session.warm(&want, count);
            let warmed = warm.is_some();
            let instances = match warm {
                Some(instances) => instances,
                None => {
                    let mut say = |text: &str| eprintln!("slate: {text}");
                    let mut instances = Instances {
                        dir: launch::instances_dir().map_err(Exit::config)?,
                        spawn: &mut launch::System,
                        watch: true,
                        say: &mut say,
                    };
                    let leases = instances.acquire(&want, count, keep).map_err(Exit::connect)?;
                    WarmApps { want, leases }
                }
            };
            let workers = instances
                .leases
                .iter()
                .take(count)
                .map(|lease| Worker::Server {
                    client: lease.client(),
                    wait: if warmed || lease.reused { 0 } else { settings.wait.value },
                })
                .collect();
            held = Some(instances);
            workers
        }
    };
    std::fs::create_dir_all(&args.out)
        .map_err(|error| Exit::config(format!("making {}: {error}", args.out.display())))?;
    if let Some(setup) = &setup {
        setup.record.write(&args.out.join(env::OUT_NAME)).map_err(Exit::config)?;
    }
    let update_baselines = args.update_baselines;
    let options = Options {
        shots,
        record,
        encoding,
        ffmpeg,
        update_baselines,
        debug,
        walk,
        seed,
        secrets: secrets.clone(),
        settle,
    };
    let redact = |text: &str| secrets.iter().fold(text.to_owned(), |text, vars| vars.redact(&text));
    let reporter = |out| {
        let reporter = Reporter::new(format, out);
        if secrets.is_empty() { reporter } else { reporter.redacting(&redact) }
    };
    let started = (SystemTime::now(), Instant::now());
    // Where the run is told while nothing else is telling it.
    let live = || if aside { Output::Aside } else { Output::Live };
    reporter(live()).run_start(total, &args.out, seed);
    // Those the run's needs skip are told first, and go in the run in their places.
    let mut ordered: Vec<Option<TestReport>> = vec![None; total];
    for (index, why) in &plan.skipped {
        let test = slots[*index].as_ref().expect("a skipped test stays in its slot");
        ordered[*index] = Some(skipped(test, &format!("skipped: {why}"), &mut reporter(live())));
    }
    let played = play_all(&workers, &tests, &args.out, &options, &reporter, live);
    session.played = true;
    // A --watch keeps the app up between runs, reuse or not; without it, its
    // watcher process quits the app once slate is stopped.
    if args.watch && !args.fresh {
        session.held = held;
    } else {
        drop(held);
    }
    for (index, report) in plan.play.iter().zip(played) {
        ordered[*index] = Some(report);
    }
    let mut reports: Vec<TestReport> = ordered.into_iter().flatten().collect();
    if let (Some(setup), Some(fresh)) = (&setup, plan.fresh)
        && let Some(report) = reports.get(fresh)
        && report.status != Status::Skipped
        && let Err(problem) = setup.use_fresh_install(&report.name, &args.out)
    {
        eprintln!("slate: warning: the fresh install wasn't marked used: {problem}");
    }
    if !secrets.is_empty() {
        for report in &mut reports {
            report.redact(&redact);
        }
    }
    let mut run = Run::new(started.0, started.1.elapsed(), &args.out, reports);
    run.seed = Some(seed);
    let code = run.summary.code();
    let mut reporter = reporter(live());
    match run.write(&args.out) {
        Ok(html) => {
            reporter.run_end(&run, Some(&html));
            Ok(code)
        }
        Err(problem) => {
            reporter.run_end(&run, None);
            Err(Exit::connect(format!("the run played, but its report wasn't saved: {problem}")))
        }
    }
}

/// Plays `tests` from one queue: each worker takes the next test when it's
/// done with one. The reports come back in the tests' order.
fn play_all<'a>(
    workers: &[Worker],
    tests: &[Test],
    out: &Path,
    options: &Options,
    reporter: &(dyn Fn(Output) -> Reporter<'a, Output> + Sync),
    told: impl Fn() -> Output + Copy + Send,
) -> Vec<TestReport> {
    let next = AtomicUsize::new(0);
    let reports: Mutex<Vec<Option<TestReport>>> = Mutex::new(vec![None; tests.len()]);
    // One worker tells each test as it goes; more tell a test once it's done.
    let live = workers.len() == 1;
    std::thread::scope(|scope| {
        for worker in workers {
            let (next, reports) = (&next, &reports);
            scope.spawn(move || {
                if let Worker::Server { wait, .. } = worker {
                    std::thread::sleep(Duration::from_millis(*wait));
                }
                // The file of the app's last test, and a before all that
                // failed on it: the global file's, or that file's.
                let mut previous: Option<&str> = None;
                let mut broken: Option<(bool, Problem)> = None;
                // What the app's before all blocks set: each worker's own.
                let mut kept = Kept::default();
                let mut index = next.fetch_add(1, Ordering::SeqCst);
                while let Some(test) = tests.get(index) {
                    let first = match previous {
                        None => Span::Run,
                        Some(file) if file != test.file => Span::File,
                        Some(_) => Span::Neither,
                    };
                    if first == Span::File && broken.as_ref().is_some_and(|(global, _)| !global) {
                        broken = None;
                    }
                    // The app's last test of its file is the one before a
                    // test of another file, so the next test is taken first.
                    let mut taken = None;
                    let mut last = || {
                        let following = next.fetch_add(1, Ordering::SeqCst);
                        taken = Some(following);
                        match tests.get(following) {
                            None => Span::Run,
                            Some(other) if other.file != test.file => Span::File,
                            Some(_) => Span::Neither,
                        }
                    };
                    let mut around = Around {
                        first,
                        last: &mut last,
                        broken: broken.as_ref().map(|(_, problem)| problem.clone()),
                        broke: None,
                        played: false,
                        kept: std::mem::take(&mut kept),
                    };
                    // One test keeps its files in the run folder; more get a folder each.
                    let dir = if tests.len() == 1 { out.to_owned() } else { out.join(&test.name) };
                    let mut reporter = reporter(if live { told() } else { Output::Held(Vec::new()) });
                    let report = if options.debug.as_ref().is_some_and(Debugger::stopped) {
                        not_played(test, &mut reporter)
                    } else {
                        worker.play(test, &dir, out, options, &mut reporter, &mut around)
                    };
                    if let Some(broke) = around.broke.take() {
                        broken = Some(broke);
                    }
                    kept = std::mem::take(&mut around.kept);
                    // A test whose app didn't answer began nothing on it.
                    let played = around.played;
                    reporter.into_inner().release();
                    reports.lock().unwrap_or_else(|poison| poison.into_inner())[index] = Some(report);
                    if played {
                        previous = Some(&test.file);
                    }
                    index = taken.unwrap_or_else(|| next.fetch_add(1, Ordering::SeqCst));
                }
            });
        }
    });
    reports.into_inner().unwrap_or_else(|poison| poison.into_inner()).into_iter().flatten().collect()
}

/// A test that isn't played, told with `warning` saying why.
fn skipped<W: Write>(test: &Test, warning: &str, reporter: &mut Reporter<'_, W>) -> TestReport {
    let mut report = test.report();
    report.status = Status::Skipped;
    report.warnings.push(warning.to_owned());
    reporter.test_start(&report);
    for step in &report.steps {
        reporter.step(&test.name, step);
    }
    reporter.test_end(&report);
    report
}

/// A run's `--env`: its record, checked against it before the first test.
struct EnvRun {
    env: Environment,
    record: Record,
    /// Where the record is kept.
    path: PathBuf,
}

impl EnvRun {
    /// The environment's record, once the run's connection is the
    /// environment's device and app, setup has made the device as the
    /// environment says (unless its record and the device agreed with it
    /// already) and the record agrees with the environment: anything else
    /// stops the run (exit 4, or 3 when the app can't be reached) before
    /// anything plays.
    fn check(env: &Environment, parallel: Option<u16>, to: Option<&str>) -> Result<Self, Exit> {
        let name = &env.name;
        if parallel.is_some_and(|count| count > 1) {
            return Err(Exit::config(format!("--env {name} runs on one device: leave --parallel out")));
        }
        let Some(to) = to else {
            return Err(Exit::config(format!(
                "--env {name}: slate drive doesn't connect to an environment's device itself yet: \
                 slate connect to {} and {}, then give --to",
                env.device.value, env.app.value
            )));
        };
        let dir = crate::connect::connections_dir().map_err(Exit::config)?;
        let connection = crate::connect::Connection::load(&dir, to).map_err(Exit::connect)?;
        env::matches(env, &connection.link)
            .map_err(|problem| Exit::config(format!("--env {name} --to {to}: {problem}")))?;
        let path = env.record_path(&launch::home().map_err(Exit::config)?);
        let record = env::permissions::ensure(env, &connection, &path)?;
        Self::with(env, record, path)
    }

    /// The environment's `record`, kept at `path`, once it agrees.
    fn with(env: &Environment, record: Record, path: PathBuf) -> Result<Self, Exit> {
        let name = &env.name;
        let differences = record.differences(env, &env.device.value);
        if !differences.is_empty() {
            return Err(Exit::config(env::stop_message(name, &record, &differences)));
        }
        Ok(Self { env: env.clone(), record, path })
    }

    fn provided(&self) -> Provided {
        Provided {
            env: Some(self.env.name.clone()),
            provides: self.env.provides.value.clone(),
            fresh: self.record.fresh(),
        }
    }

    /// The fresh install was used up by `test`: said in the record and its
    /// copy in the run folder.
    fn use_fresh_install(&self, test: &str, out: &Path) -> Result<(), String> {
        let mut record = self.record.clone();
        let Some(fresh) = &mut record.fresh_install else {
            return Ok(());
        };
        fresh.used_by = Some(test.to_owned());
        record.write(&self.path)?;
        record.write(&out.join(env::OUT_NAME))
    }
}

/// A test the debugger stopped the run before.
fn not_played<W: Write>(test: &Test, reporter: &mut Reporter<'_, W>) -> TestReport {
    skipped(test, "not played: the debugger stopped the run", reporter)
}

/// Where a test is told: straight to stdout, or held until it's done so
/// tests played at once don't mix their lines.
enum Output {
    Live,
    /// Straight to stderr.
    Aside,
    Held(Vec<u8>),
}

impl Output {
    /// Tells what was held, all at once.
    fn release(self) {
        if let Output::Held(text) = self {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(&text);
            let _ = stdout.flush();
        }
    }
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match self {
            Output::Live => std::io::stdout().write(bytes),
            Output::Aside => std::io::stderr().write(bytes),
            Output::Held(text) => text.write(bytes),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Output::Live => std::io::stdout().flush(),
            Output::Aside => std::io::stderr().flush(),
            Output::Held(_) => Ok(()),
        }
    }
}

/// `slate check`: reads steps files and `.slate` test files (and every
/// `.json` and `.slate` in a folder) without an app, and says what's wrong
/// with each. A `.slate` file of only definitions, for others to import,
/// is fine without tests. With `json`, says it as one JSON object.
pub fn check(paths: &[PathBuf], json: bool) -> Result<Code, Exit> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            let entries =
                std::fs::read_dir(path).map_err(|error| Exit::parse(format!("{}: {error}", path.display())))?;
            let mut found: Vec<PathBuf> = entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| {
                    path.extension().is_some_and(|extension| extension == "json") || lang::is_test_file(path)
                })
                .collect();
            found.sort();
            files.extend(found);
        } else {
            files.push(path.clone());
        }
    }
    if files.is_empty() {
        return Err(Exit::parse("no steps files to check"));
    }
    let checked: Vec<Checked> = files.iter().map(|file| checked(file)).collect();
    let problems = checked.iter().filter(|checked| checked.problem.is_some()).count();
    if json {
        let report = serde_json::json!({ "files": checked, "checked": files.len(), "problems": problems });
        println!("{}", serde_json::to_string_pretty(&report).expect("a check's report is JSON"));
    } else {
        for checked in &checked {
            println!("{checked}");
        }
        println!("{} files, {} with problems", files.len(), problems);
    }
    Ok(if problems > 0 { Code::Parse } else { Code::Pass })
}

/// What `slate check` found of one file.
#[derive(Debug, serde::Serialize)]
struct Checked {
    file: PathBuf,
    /// For a file of only definitions, for others to import: its functions.
    #[serde(skip_serializing_if = "Option::is_none")]
    functions: Option<usize>,
    /// For a `.slate` file with tests: how many.
    #[serde(skip_serializing_if = "Option::is_none")]
    tests: Option<usize>,
    steps: usize,
    /// What an app's server can't play as it's written.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
    /// Why it doesn't read.
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

fn checked(file: &Path) -> Checked {
    let mut checked =
        Checked { file: file.to_path_buf(), functions: None, tests: None, steps: 0, notes: Vec::new(), problem: None };
    if let Some(functions) = lang::library(file) {
        checked.functions = Some(functions);
        return checked;
    }
    match read(file) {
        Ok(tests) => {
            checked.steps = tests.iter().map(|test| test.lines.len()).sum();
            checked.tests = lang::is_test_file(file).then_some(tests.len());
            checked.notes = tests.iter().filter_map(|test| server_ready(test).err()).collect();
        }
        Err(problem) => checked.problem = Some(problem),
    }
    checked
}

impl std::fmt::Display for Checked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let plural = |count: usize, what: &str| format!("{count} {what}{}", if count == 1 { "" } else { "s" });
        let file = self.file.display();
        if let Some(problem) = &self.problem {
            return write!(f, "✗ {problem}");
        }
        if let Some(functions) = self.functions {
            return write!(f, "✓ {file} (no tests: a file others import, {})", plural(functions, "function"));
        }
        let steps = plural(self.steps, "step");
        match self.tests {
            Some(tests) => write!(f, "✓ {file} ({}, {steps})", plural(tests, "test"))?,
            None => write!(f, "✓ {file} ({steps})")?,
        }
        for note in &self.notes {
            write!(f, "\n  note: {note} (an app slate launches plays it itself, with no step times; not with --to)")?;
        }
        Ok(())
    }
}

/// Whether each step's selectors can go to an app's server as refs (`remote::selectors`).
pub(crate) fn server_ready(test: &Test) -> Result<(), String> {
    for (index, line) in test.lines.iter().enumerate() {
        for item in test.leaves(std::slice::from_ref(line)) {
            if let Item::Step(step) = item.inner() {
                let body = serde_json::to_value(step).map_err(|error| error.to_string())?;
                if step.act_form().is_some() {
                    remote::selectors(&body)
                        .map_err(|problem| format!("{}:{}: step {}: {problem}", test.file, line.line, index + 1))?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{self, Fake, Reply};
    use crate::report::{ChangeKind, Saved, SavedKind, StateChange};
    use crate::report::{Format, Kind};
    use image::RgbaImage;
    use serde_json::json;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        let image = RgbaImage::from_pixel(width, height, image::Rgba([1, 2, 3, 255]));
        image.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    fn test(text: &str) -> Test {
        Test {
            name: "t".into(),
            tags: Vec::new(),
            needs: Vec::new(),
            file: "t.json".into(),
            path: "t.json".into(),
            lines: parse(text).unwrap(),
            expanded: None,
            functions: Default::default(),
            names: Default::default(),
            hooks: Default::default(),
            template: None,
            rows: None,
            row: None,
        }
    }

    #[test]
    fn files_to_drop_go_named_from_the_test_files_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = std::fs::canonicalize(dir.path()).unwrap();
        let step: Step =
            serde_json::from_value(json!({"drop": {"paths": ["files/a.md", "/b.txt"], "node": "files"}})).unwrap();
        let Step::Drop(drop) = sent(&step, &dir.path().join("t.json")) else { panic!("a drop") };
        assert_eq!(drop.paths, [folder.join("files/a.md").to_string_lossy().into_owned(), "/b.txt".to_owned()]);
        let press = Step::Press(slate::tree::Target::Id("send".into()));
        assert_eq!(sent(&press, Path::new("t.json")), press);
    }

    fn options(shots: Shots) -> Options {
        Options {
            shots,
            record: false,
            encoding: Encoding::Gif,
            ffmpeg: None,
            update_baselines: false,
            debug: None,
            walk: None,
            seed: 0,
            secrets: Vec::new(),
            settle: None,
        }
    }

    fn played(fake: &Fake, test: &Test, shots: Shots) -> (TestReport, tempfile::TempDir, String) {
        let out = tempfile::tempdir().unwrap();
        let mut reporter = Reporter::new(Format::Verbose, Vec::new());
        let report = play(
            &Client::new(fake.port, "t"),
            test,
            out.path(),
            out.path(),
            &options(shots),
            &mut reporter,
            &mut Around::alone(&mut || Span::Run),
        );
        (report, out, String::from_utf8(reporter.into_inner()).unwrap())
    }

    #[test]
    fn a_compare_that_fails_still_reports_its_pictures() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&[])),
            "GET /tree" => Reply::json(200, fake::tree()),
            _ => Reply { body: png(393, 852), ..Reply::default() },
        });
        let dir = tempfile::tempdir().unwrap();
        let mut test = test(r#"[{"compare": "home"}]"#);
        test.path = dir.path().join("t.json");
        assert!(test.compares());
        let mut reporter = Reporter::new(Format::Verbose, Vec::new());
        let mut options = options(Shots::Never);
        let client = Client::new(fake.port, "t");
        let report = play(
            &client,
            &test,
            dir.path(),
            dir.path(),
            &options,
            &mut reporter,
            &mut Around::alone(&mut || Span::Run),
        );
        assert_eq!(report.status, Status::Failed);
        assert_eq!(report.steps[0].saved, [Saved { kind: SavedKind::Shot, path: "home.png".into() }]);

        options.update_baselines = true;
        let report = play(
            &client,
            &test,
            dir.path(),
            dir.path(),
            &options,
            &mut reporter,
            &mut Around::alone(&mut || Span::Run),
        );
        assert_eq!(report.status, Status::Passed);
        assert!(dir.path().join("baselines/flutter-ios/home.png").is_file());
        assert!(report.warnings[0].starts_with("saved the baseline "), "{:?}", report.warnings);
    }

    #[test]
    fn each_step_keeps_the_line_it_starts_on() {
        let text =
            "[\n  {\"press\": \"send\"},\n\n  {\"type\": \"a,]}\\\"\"},  {\"key\": \"cmd-k\"},\n  {\"wait\":\n 5}\n]";
        let lines: Vec<usize> = parse(text).unwrap().iter().map(|line| line.line).collect();
        assert_eq!(lines, [2, 4, 4, 5]);
        assert_eq!(starts("[]"), Vec::<usize>::new());
    }

    #[test]
    fn runner_steps_are_read_apart_from_the_app_steps() {
        let lines = parse(
            r#"[{"record": "all"}, {"press": "send"}, {"record": {"name": "two", "format": "mp4"}},
                {"stop_record": "two"}, {"stop_record": "all"}]"#,
        )
        .unwrap();
        let items: Vec<Item> = lines.into_iter().map(|line| line.item).collect();
        assert_eq!(items[0], Item::Record { name: "all".into(), encoding: None });
        assert!(matches!(items[1], Item::Step(Step::Press(_))));
        assert_eq!(items[2], Item::Record { name: "two".into(), encoding: Some(Encoding::Mp4) });
        assert_eq!(items[3], Item::StopRecord("two".into()));
        assert_eq!(items[0].describe(), "record \"all\"");
    }

    #[test]
    fn every_steps_file_form_the_registry_gives_reads() {
        for entry in slate::registry::ENTRIES {
            for json in entry.json {
                // A recording stops only once it's started.
                let start = if json.starts_with(r#"{"stop_record""#) { r#"{"record": "typing"}, "# } else { "" };
                parse(&format!("[{start}{json}]"))
                    .unwrap_or_else(|problem| panic!("`{}`'s {json}: {problem}", entry.name));
            }
        }
    }

    #[test]
    fn a_bad_steps_file_says_where() {
        let problem = |text: &str| parse(text).unwrap_err();
        let said = problem("[\n {\"press\": \"a\"},\n {\"tap\": 1}\n]");
        assert!(said.starts_with("3: step 2: unknown variant `tap`, expected one of `key`"), "{said}");
        assert!(!said.contains("at line"), "{said}");
        assert!(problem("[\n {\"press\": \"a\"}\n {\"press\": \"b\"}]").starts_with("3:2: expected `,` or `]`"));
        assert_eq!(
            problem("[{\"shot\": \"a\"}, {\"tree\": \"a\"}]"),
            "1: step 2: there's already a shot, menus, tree or compare called \"a\""
        );
        assert_eq!(
            problem("[{\"record\": \"a\"}, {\"record\": \"a\"}]"),
            "1: step 2: there's already a recording called \"a\""
        );
        assert_eq!(problem("[{\"stop_record\": \"a\"}]"), "1: step 1: no recording called \"a\" is running");
        assert!(problem("[{\"record\": \"../a\"}]").contains("can't name a recording"));
        assert!(problem("[{\"record\": {\"name\": \"a\", \"fps\": 3}}]").contains("unknown field `fps`"));
        assert!(problem("[{\"shot\": \".a\"}]").starts_with("1: step 1: "), "{}", problem("[{\"shot\": \".a\"}]"));
        assert!(!problem("[{\"shot\": \".a\"}]").contains("step 1 ("), "the inner step number is dropped");
    }

    #[test]
    fn files_with_one_name_get_their_own() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["a", "b"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
            std::fs::write(dir.path().join(folder).join("login.json"), "[]").unwrap();
        }
        let tests = read_all(&[dir.path().join("a/login.json"), dir.path().join("b/login.json")]).unwrap();
        assert_eq!(tests.iter().map(|test| test.name.as_str()).collect::<Vec<_>>(), ["login", "login-2"]);
        let problem = read_all(&[dir.path().join("a/login.json"), dir.path().join("gone.json")]).unwrap_err();
        assert_eq!(problem.code, Code::Parse);
        assert!(problem.message.contains("gone.json"));
    }

    #[test]
    fn a_step_that_acts_waits_for_idle_after_it_until_settle_off() {
        let waits = Mutex::new(0);
        let fake = Fake::start(move |request| match request.line().as_str() {
            "GET /info" => {
                let mut info = fake::info(&["press"]);
                info["idle"] = true.into();
                Reply::json(200, info)
            }
            line if line.starts_with("POST /wait") => {
                let mut waits = waits.lock().unwrap();
                *waits += 1;
                match *waits {
                    1 => Reply::json(200, json!({"idle": true, "busy": []})),
                    _ => Reply::error(408, "timeout", "still busy after 2000 ms: an animation is running"),
                }
            }
            _ => Reply::json(200, json!({})),
        });
        let test = test(
            r#"[
                {"press": "send"},
                {"wait": 1},
                {"press": "send"},
                {"settle": false},
                {"press": "send"},
                {"settle": true},
                {"press": "send"}
            ]"#,
        );
        let out = tempfile::tempdir().unwrap();
        let mut reporter = Reporter::new(Format::Verbose, Vec::new());
        let options = Options { settle: Some(2000), ..options(Shots::Never) };
        let client = Client::new(fake.port, "t");
        let report = play(
            &client,
            &test,
            out.path(),
            out.path(),
            &options,
            &mut reporter,
            &mut Around::alone(&mut || Span::Run),
        );
        assert_eq!(report.status, Status::Passed, "{:?}", report.problem);
        let idle = r#"POST /wait {"idle":true,"timeout":2000}"#;
        let press = r#"POST /act {"press":"send"}"#;
        assert_eq!(fake.lines(), ["GET /info", press, idle, press, idle, press, press, idle]);
        let settled: Vec<bool> = report.steps.iter().map(|step| step.settle_ms.is_some()).collect();
        assert_eq!(settled, [true, false, true, false, false, false, true]);
        assert_eq!(report.settle_ms, report.steps.iter().filter_map(|step| step.settle_ms).sum::<u64>());
        assert_eq!(
            report.warnings,
            ["the app wasn't idle after steps 3 and 7: still busy after 2000 ms: an animation is running; \
                 the next step played anyway (settle off stops the wait)"]
        );
    }

    #[test]
    fn play_sends_each_step_where_the_protocol_says_and_saves_what_it_reads() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["press", "focus", "click", "type", "menus"])),
            "GET /tree" => Reply::json(200, fake::tree()),
            "GET /shot" => {
                Reply { body: png(4, 2), headers: vec![("Slate-Scale".into(), "2".into())], ..Reply::default() }
            }
            "POST /act" if request.json().get("menus").is_some() => {
                Reply::json(200, json!({"menus": [{"title": "View", "enabled": true}]}))
            }
            "POST /act" => Reply::json(200, json!({})),
            _ => Reply::json(200, json!({"node": {}})),
        });
        let test = test(
            r#"[
                {"until": "send"},
                {"press": "send"},
                {"focus": {"role": "button", "label": "Send"}},
                {"click": {"node": {"select": "listitem in #inbox last"}}},
                {"type": "hi"},
                {"wait": 1},
                {"shot": "after"},
                {"tree": "start"},
                {"menus": "bar"}
            ]"#,
        );
        let (report, out, _) = played(&fake, &test, Shots::Failure);
        assert_eq!(report.status, Status::Passed, "{:?}", report.problem);
        assert!(report.steps.iter().all(|step| step.status == Status::Passed && step.duration_ms.is_some()));
        assert_eq!(report.app.as_deref(), Some("Example (com.example.app) 1.2.0, flutter on ios, release"));
        assert_eq!(
            fake.lines(),
            [
                "GET /info",
                r#"POST /wait {"node":"send","timeout":10000}"#,
                r#"POST /act {"press":"send"}"#,
                r#"POST /act {"focus":{"label":"Send","role":"button"}}"#,
                "GET /tree",
                r#"POST /act {"click":{"button":"left","count":1,"node":{"ref":52}}}"#,
                r#"POST /act {"type":"hi"}"#,
                "GET /shot",
                "GET /tree",
                r#"POST /act {"menus":"bar"}"#,
            ]
        );
        assert_eq!(image::open(out.path().join("after.png")).unwrap().to_rgba8().dimensions(), (2, 1));
        let saved: slate::tree::Tree =
            serde_json::from_str(&std::fs::read_to_string(out.path().join("start.json")).unwrap()).unwrap();
        assert_eq!(saved.nodes[0].children[0].id.as_deref(), Some("send"));
        let menus: Value =
            serde_json::from_str(&std::fs::read_to_string(out.path().join("bar.json")).unwrap()).unwrap();
        assert_eq!(menus[0]["title"], "View");
        assert_eq!(report.steps[6].saved, [Saved { kind: SavedKind::Shot, path: "after.png".into() }]);
        assert_eq!(report.steps[8].saved[0].kind, SavedKind::Menus);
        assert!(report.saved.is_empty(), "no shot after a test that passed");
    }

    #[test]
    fn parallel_workers_share_one_queue_and_report_in_order() {
        let fakes: Vec<Fake> = (0..2)
            .map(|_| {
                Fake::start(|request| match request.line().as_str() {
                    "GET /info" => Reply::json(200, fake::info(&["type"])),
                    _ => Reply::json(200, json!({})),
                })
            })
            .collect();
        let workers: Vec<Worker> =
            fakes.iter().map(|fake| Worker::Server { client: Client::new(fake.port, "t"), wait: 0 }).collect();
        let tests: Vec<Test> = (0..5)
            .map(|index| Test { name: format!("t{index}"), ..test(&format!(r#"[{{"type": "{index}"}}]"#)) })
            .collect();
        let out = tempfile::tempdir().unwrap();
        let reporter = |output| Reporter::new(Format::Json, output);
        let reports = play_all(&workers, &tests, out.path(), &options(Shots::Never), &reporter, || Output::Live);
        let names: Vec<&str> = reports.iter().map(|report| report.name.as_str()).collect();
        assert_eq!(names, ["t0", "t1", "t2", "t3", "t4"]);
        assert!(reports.iter().all(|report| report.status == Status::Passed));
        let typed = |fake: &Fake| fake.lines().iter().filter(|line| line.starts_with("POST /act")).count();
        assert_eq!(typed(&fakes[0]) + typed(&fakes[1]), 5, "each test played once");
    }

    #[test]
    fn secrets_are_redacted_from_what_is_told() {
        use crate::config::{Source, Var};
        let vars = Vars(
            [(
                "password".to_owned(),
                Var {
                    description: None,
                    secret: true,
                    env: "SLATE_VAR_PASSWORD".into(),
                    value: Some(Set { value: "hunter2".into(), from: Source::Flag }),
                },
            )]
            .into(),
        );
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["type"])),
            _ => Reply::error(400, "bad", "can't type \"hunter2\""),
        });
        let test = test(r#"[{"type": "hunter2"}]"#);
        let out = tempfile::tempdir().unwrap();
        let redact = |text: &str| vars.redact(text);
        let mut reporter = Reporter::new(Format::Ndjson, Vec::new()).redacting(&redact);
        let mut report = play(
            &Client::new(fake.port, "t"),
            &test,
            out.path(),
            out.path(),
            &options(Shots::Never),
            &mut reporter,
            &mut Around::alone(&mut || Span::Run),
        );
        let told = String::from_utf8(reporter.into_inner()).unwrap();
        assert!(!told.contains("hunter2"), "{told}");
        assert!(told.contains("***"), "{told}");
        report.redact(&redact);
        assert!(!serde_json::to_string(&report).unwrap().contains("hunter2"));
    }

    /// An app with one row that a click selects in the tree, drawing its
    /// highlight when `drawn`.
    fn selects(drawn: bool) -> Fake {
        let clicked = Arc::new(AtomicUsize::new(0));
        Fake::start(move |request| {
            let selected = clicked.load(Ordering::SeqCst) > 0;
            match request.line().as_str() {
                "GET /info" => Reply::json(200, fake::info(&["click", "hover"])),
                "GET /tree" => Reply::json(
                    200,
                    json!({"rev": 1, "window": {"width": 8.0, "height": 8.0, "scale": 1.0}, "nodes": [{
                        "ref": 1, "role": "GenericContainer", "enabled": true, "focused": false,
                        "frame": {"x": 0.0, "y": 0.0, "width": 8.0, "height": 8.0},
                        "children": [{
                            "ref": 2, "role": "ListItem", "id": "row", "selected": selected,
                            "enabled": true, "focused": false, "children": [],
                            "frame": {"x": 2.0, "y": 2.0, "width": 4.0, "height": 4.0}
                        }]
                    }]}),
                ),
                "GET /shot" => {
                    let mut image = RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 255, 255]));
                    if selected && drawn {
                        image.put_pixel(3, 3, image::Rgba([0, 90, 255, 255]));
                    }
                    let mut bytes = Vec::new();
                    image.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
                    Reply { body: bytes, ..Reply::default() }
                }
                "POST /act" => {
                    if request.json().get("click").is_some() {
                        clicked.fetch_add(1, Ordering::SeqCst);
                    }
                    Reply::json(200, json!({}))
                }
                _ => Reply::error(404, "no_endpoint", "no"),
            }
        })
    }

    #[test]
    fn a_state_expect_passes_when_the_nodes_area_changed_and_fails_when_it_looks_the_same() {
        let steps = r#"[{"click": "row"}, {"expect": {"node": "row", "is": "selected"}}]"#;
        let drawn = selects(true);
        let (report, _out, _) = played(&drawn, &test(steps), Shots::Never);
        assert_eq!(report.status, Status::Passed, "{:?}", report.problem);
        assert_eq!(report.steps[1].step, "expect \"row\" is selected");
        let changed = &report.steps[0].changes[0];
        assert_eq!(changed.states[0].failed_step, None);
        for (path, part) in [(&changed.before, "before"), (&changed.after, "after")] {
            let path = path.as_deref().unwrap();
            assert!(path.ends_with(&format!("step-1-change-1-{part}.png")), "{path}");
            assert!(_out.path().join(path).is_file(), "{path}");
        }
        let lines = drawn.lines();
        let click = lines.iter().position(|line| line.contains("\"click\"")).unwrap();
        assert_eq!(
            lines[click - 3..click],
            [r#"POST /act {"hover":{"node":"row"}}"#.to_owned(), "GET /tree".into(), "GET /shot".into()],
            "the shot before the click has the pointer over the row: {lines:?}"
        );

        let (report, _out, _) = played(&selects(false), &test(steps), Shots::Never);
        assert_eq!(report.status, Status::Failed);
        let problem = report.steps[1].problem.as_ref().unwrap();
        assert_eq!(
            problem.message,
            "\"row\" is selected in the tree, but its area looks the same as before `click \"row\"` (line 1)"
        );
        let saved: Vec<&str> = report.steps[1].saved.iter().map(|saved| saved.path.as_str()).collect();
        assert_eq!(saved, ["step-2-before.png", "step-2-after.png"]);
        let changed = &report.steps[0].changes[0];
        assert_eq!((changed.node.as_str(), changed.change), ("#row", ChangeKind::State));
        assert_eq!(
            changed.states,
            [StateChange { state: "selected".into(), from: false, to: true, failed_step: Some(2) }]
        );
        assert!(report.steps[1].changes.is_empty());
    }

    #[test]
    fn a_state_that_never_changed_or_a_test_that_checks_none_is_judged_on_the_tree_alone() {
        let fake = selects(false);
        let (report, _out, _) =
            played(&fake, &test(r#"[{"expect": {"node": "row", "is": "not selected"}}]"#), Shots::Never);
        assert_eq!(report.status, Status::Passed, "{:?}", report.problem);
        assert_eq!(report.steps[0].step, "expect \"row\" is not selected → tree only");
        let fake = selects(false);
        let (report, _out, _) =
            played(&fake, &test(r#"[{"click": "row"}, {"expect": {"node": "row", "text": ""}}]"#), Shots::Never);
        assert_ne!(report.status, Status::Skipped);
        assert!(!fake.lines().iter().any(|line| line == "GET /shot" || line.contains("hover")), "{:?}", fake.lines());
    }

    #[test]
    fn a_state_wait_waits_for_the_area_to_change_and_fails_like_an_expect() {
        let steps = r#"[{"click": "row"}, {"until": {"node": "row", "is": "selected", "timeout": 300}}]"#;
        let (report, _out, _) = played(&selects(true), &test(steps), Shots::Never);
        assert_eq!(report.status, Status::Passed, "{:?}", report.problem);
        let (report, _out, _) = played(&selects(false), &test(steps), Shots::Never);
        let problem = report.steps[1].problem.as_ref().unwrap();
        assert!(
            problem.message.ends_with("looks the same as before `click \"row\"` (line 1) after 300 ms"),
            "{problem:?}"
        );
        assert_eq!(report.steps[1].saved.len(), 2);
    }

    #[test]
    fn a_failure_stops_the_test_skips_the_rest_and_shoots_the_app() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["press", "type"])),
            "GET /shot" => Reply { body: png(6, 4), ..Reply::default() },
            "POST /act" if request.json().get("press").is_some() => Reply::error(404, "no_node", "no node is \"gone\""),
            _ => Reply::json(200, json!({})),
        });
        let test = test("[{\"type\": \"a\"},\n {\"press\": \"gone\"},\n {\"type\": \"b\"}]");
        let (report, out, told) = played(&fake, &test, Shots::Failure);
        assert_eq!(report.status, Status::Failed);
        assert_eq!(report.failed_step, Some(2));
        assert_eq!(report.problem, Some(Problem::failure("no node is \"gone\" (no_node)")));
        let statuses: Vec<Status> = report.steps.iter().map(|step| step.status).collect();
        assert_eq!(statuses, [Status::Passed, Status::Failed, Status::Skipped]);
        assert_eq!(report.place().as_deref(), Some("t.json:2, step 2 (press \"gone\")"));
        assert_eq!(report.saved, [Saved { kind: SavedKind::Shot, path: "captures/t-failure.png".into() }]);
        assert!(out.path().join("captures/t-failure.png").is_file());
        assert!(!fake.lines().contains(&r#"POST /act {"type":"b"}"#.to_owned()), "step 3 never went");
        assert!(told.contains("  - 3. type \"b\""), "skipped steps are told too: {told}");
    }

    #[test]
    fn value_lines_read_the_tree_and_play_what_they_work_out() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["type", "focus"])),
            "GET /tree" => Reply::json(200, fake::tree()),
            _ => Reply::json(200, json!({})),
        });
        let text = "test \"t\" {\n  let rows = count(\"Lunch?\") + count(\"Invoice\")\n  type \"rows \" + rows into #send\n  expect rows == 3\n}\n";
        let test = crate::lang::tests(Path::new("t.slate"), text, &mut unexpanded).unwrap().remove(0);
        assert!(test.has_values());
        let (report, _out, told) = played(&fake, &test, Shots::Never);
        let steps: Vec<&str> = report.steps.iter().map(|step| step.step.as_str()).collect();
        assert_eq!(
            steps,
            [
                r#"let rows = count("Lunch?") + count("Invoice") → 2"#,
                r#"focus "send""#,
                r#"type "rows " + rows into #send → "rows 2""#,
                "expect rows == 3"
            ]
        );
        assert!(fake.lines().contains(&r#"POST /act {"type":"rows 2"}"#.to_owned()), "{:?}", fake.lines());
        assert_eq!(report.failed_step, Some(4));
        let problem = report.problem.unwrap();
        assert_eq!(problem.kind, Kind::Failure);
        assert_eq!((problem.expected.as_deref(), problem.actual.as_deref()), (Some("== 3"), Some("2")));
        assert!(told.contains("→ 2"), "{told}");
    }

    #[test]
    fn what_an_http_request_sends_or_gets_that_is_secret_stays_out_of_the_report() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["type"])),
            "POST /login" => Reply::json(200, json!({"token": "tok-1234567", "user": "ann"})),
            _ => Reply::json(200, json!({})),
        });
        let text = format!(
            "test \"t\" {{\n  let r = http post \"http://127.0.0.1:{}/login\" body {{password: \"hunter22\"}}\n  \
             assume r.body.token == r.body.user\n}}\n",
            fake.port
        );
        let test = crate::lang::tests(Path::new("t.slate"), &text, &mut unexpanded).unwrap().remove(0);
        let (report, _out, told) = played(&fake, &test, Shots::Never);
        assert!(report.steps[0].step.contains(r#"token: "***""#), "{:?}", report.steps[0].step);
        assert!(report.steps[0].step.contains(r#"user: "ann""#), "{:?}", report.steps[0].step);
        let problem = report.problem.unwrap();
        assert_eq!(problem.actual.as_deref(), Some(r#""***""#));
        let all = format!("{told}{:?}", report.steps);
        assert!(!all.contains("tok-1234567") && !all.contains("hunter22"), "{all}");
    }

    #[test]
    fn every_test_is_shot_with_shots_every_and_none_with_never() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["type"])),
            "GET /shot" => Reply { body: png(6, 4), ..Reply::default() },
            _ => Reply::json(200, json!({})),
        });
        let (report, _out, _) = played(&fake, &test(r#"[{"type": "a"}]"#), Shots::Every);
        assert_eq!(report.saved, [Saved { kind: SavedKind::Shot, path: "captures/t-end.png".into() }]);
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["type"])),
            _ => Reply::error(422, "failed", "nope"),
        });
        let (report, _out, _) = played(&fake, &test(r#"[{"type": "a"}]"#), Shots::Never);
        assert_eq!(report.status, Status::Failed);
        assert!(report.saved.is_empty() && report.warnings.is_empty());
        assert!(!fake.lines().contains(&"GET /shot".to_owned()));
    }

    #[test]
    fn an_app_that_does_not_answer_is_an_error_not_a_failure() {
        let fake = Fake::start(|_| Reply::error(401, "unauthorized", "bad token"));
        let (report, _out, _) = played(&fake, &test(r#"[{"type": "a"}]"#), Shots::Failure);
        assert_eq!(report.status, Status::Error);
        assert_eq!(report.failed_step, None);
        assert_eq!(report.steps[0].status, Status::Skipped);
        assert!(report.warnings.is_empty(), "no warning for the shot an unreachable app couldn't give");
        let port = { std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port() };
        let out = tempfile::tempdir().unwrap();
        let mut reporter = Reporter::new(Format::Text, Vec::new());
        let client = Client::new(port, "t");
        let report = play(
            &client,
            &test(r#"[{"type": "a"}]"#),
            out.path(),
            out.path(),
            &options(Shots::Failure),
            &mut reporter,
            &mut Around::alone(&mut || Span::Run),
        );
        assert_eq!(report.problem.unwrap().kind, Kind::Error);
    }

    #[test]
    fn a_step_the_server_does_not_do_is_an_error_at_that_step_before_any_plays() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["press"])),
            _ => Reply::json(200, json!({})),
        });
        let (report, _out, _) = played(&fake, &test(r#"[{"press": "send"}, {"key": "cmd-k"}]"#), Shots::Never);
        assert_eq!(report.status, Status::Error);
        assert_eq!(report.failed_step, Some(2));
        assert_eq!(report.problem.unwrap().message, "slate_flutter 0.1.0 doesn't do key; it does press");
        assert_eq!(report.steps[0].status, Status::Skipped);
        assert_eq!(fake.lines(), ["GET /info"]);
    }

    #[test]
    fn an_in_window_block_plays_its_steps_in_that_window() {
        let fake = Fake::start(|request| match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/info") => {
                let mut info = fake::info(&["press", "close_window"]);
                info["windows"] = true.into();
                Reply::json(200, info)
            }
            ("GET", _) => Reply { body: png(4, 2), ..Reply::default() },
            _ => Reply::json(200, json!({})),
        });
        let test = test(
            r#"[
                {"press": "accounts"},
                {"wait_for_window": "Accounts"},
                {"in_window": {"window": "Accounts", "steps": [
                    {"press": "add"},
                    {"shot": "accounts"},
                    {"close_window": {}}
                ]}},
                {"wait_for_window": {"window": "Accounts", "gone": true, "timeout": 2000}},
                {"press": "send"}
            ]"#,
        );
        let (report, out, told) = played(&fake, &test, Shots::Never);
        assert_eq!(report.status, Status::Passed, "{:?}", report.problem);
        assert_eq!(
            fake.lines(),
            [
                "GET /info",
                r#"POST /act {"press":"accounts"}"#,
                r#"POST /wait {"window":"Accounts","timeout":10000}"#,
                r#"POST /act?window=Accounts {"press":"add"}"#,
                "GET /shot?window=Accounts",
                r#"POST /act?window=Accounts {"close_window":{}}"#,
                r#"POST /wait {"window":"Accounts","gone":true,"timeout":2000}"#,
                r#"POST /act {"press":"send"}"#,
            ]
        );
        assert!(out.path().join("accounts.png").exists());
        assert!(told.contains("in window \"Accounts\" › press \"add\""), "{told}");
    }

    #[test]
    fn the_app_settles_in_the_main_window_after_a_block_closes_its_own() {
        let closed = std::sync::atomic::AtomicBool::new(false);
        let fake = Fake::start(move |request| match request.line().as_str() {
            "GET /info" => {
                let mut info = fake::info(&["press", "close_window"]);
                info["windows"] = true.into();
                info["idle"] = true.into();
                Reply::json(200, info)
            }
            line if line.starts_with("POST /act?window=Accounts {\"close") => {
                closed.store(true, std::sync::atomic::Ordering::SeqCst);
                Reply::json(200, json!({}))
            }
            line if line.starts_with("POST /wait?window=") && closed.load(std::sync::atomic::Ordering::SeqCst) => {
                Reply::error(404, "no_window", "no window is \"Accounts\"")
            }
            _ => Reply::json(200, json!({"idle": true, "busy": []})),
        });
        let test =
            test(r#"[{"in_window": {"window": "Accounts", "steps": [{"press": "add"}, {"close_window": {}}]}}]"#);
        let out = tempfile::tempdir().unwrap();
        let mut reporter = Reporter::new(Format::Verbose, Vec::new());
        let options = Options { settle: Some(2000), ..options(Shots::Never) };
        let report = play(
            &Client::new(fake.port, "t"),
            &test,
            out.path(),
            out.path(),
            &options,
            &mut reporter,
            &mut Around::alone(&mut || Span::Run),
        );
        assert_eq!(report.status, Status::Passed, "{:?}", report.problem);
        let idle = r#"{"idle":true,"timeout":2000}"#;
        assert_eq!(
            fake.lines(),
            [
                "GET /info".to_owned(),
                r#"POST /act?window=Accounts {"press":"add"}"#.to_owned(),
                format!("POST /wait?window=Accounts {idle}"),
                r#"POST /act?window=Accounts {"close_window":{}}"#.to_owned(),
                format!("POST /wait {idle}"),
            ]
        );
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }

    #[test]
    fn window_steps_are_an_error_before_any_plays_on_a_server_with_one_window() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["press"])),
            _ => Reply::json(200, json!({})),
        });
        let block = test(r#"[{"press": "a"}, {"in_window": {"window": "Accounts", "steps": [{"press": "b"}]}}]"#);
        let (report, _out, _) = played(&fake, &block, Shots::Never);
        assert_eq!((report.status, report.failed_step), (Status::Error, Some(2)));
        assert_eq!(
            report.problem.unwrap().message,
            r#"slate_flutter 0.1.0 drives one window, so it can't play in window "Accounts""#
        );
        let wait = test(r#"[{"press": "a"}, {"wait_for_window": "Accounts"}]"#);
        let (report, _out, _) = played(&fake, &wait, Shots::Never);
        assert_eq!(
            report.problem.unwrap().message,
            r#"slate_flutter 0.1.0 drives one window, so it can't wait for window "Accounts""#
        );
        assert_eq!(fake.lines(), ["GET /info", "GET /info"]);
    }

    #[test]
    fn an_in_window_block_in_a_steps_file_says_what_is_wrong() {
        let problem = |text: &str| parse(text).unwrap_err();
        assert!(problem(r#"[{"in_window": {"steps": []}}]"#).contains("missing field `window`"));
        assert_eq!(
            problem(r#"[{"in_window": {"window": " ", "steps": []}}]"#),
            "1: step 1: in_window needs the window's title or id"
        );
        assert!(problem(r#"[{"in_window": {"window": "A", "steps": [{"tap": 1}]}}]"#).contains("in_window step 1:"));
        assert_eq!(
            problem(r#"[{"shot": "a"}, {"in_window": {"window": "A", "steps": [{"shot": "a"}]}}]"#),
            "1: step 2: there's already a shot, menus, tree or compare called \"a\""
        );
    }

    #[test]
    fn scroll_steps_play_as_pages_on_a_server_that_scrolls_only_a_node_by_page() {
        let fake = fake::paged(50);
        let steps = r#"[{"scroll": {"node": "list", "until": "row-40"}}, {"expect": "row-40"},
            {"scroll": {"node": "list", "ticks": -2}}, {"scroll": {"node": "list", "to": "top"}}, {"expect": "row-0"}]"#;
        let (report, _out, _) = played(&fake, &test(steps), Shots::Never);
        assert_eq!(report.status, Status::Passed, "{:?}", report.problem);
    }

    #[test]
    fn record_steps_save_a_video_of_their_stretch() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["type"])),
            "GET /shot" => Reply { body: png(8, 8), ..Reply::default() },
            _ => Reply::json(200, json!({})),
        });
        let test = test(r#"[{"record": "typing"}, {"type": "a"}, {"wait": 150}, {"stop_record": "typing"}]"#);
        let (report, out, _) = played(&fake, &test, Shots::Never);
        assert_eq!(report.status, Status::Passed, "{:?}", report.problem);
        assert_eq!(report.saved, [Saved { kind: SavedKind::Video, path: "typing.gif".into() }]);
        assert!(out.path().join("typing.gif").is_file());
    }

    #[test]
    fn check_reads_files_and_folders_and_says_what_is_wrong() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("good.json"), r#"[{"press": "send"}]"#).unwrap();
        std::fs::write(dir.path().join("notes.txt"), "not a steps file").unwrap();
        assert_eq!(check(&[dir.path().to_owned()], false).unwrap(), Code::Pass);
        std::fs::write(dir.path().join("bad.json"), r#"[{"press": "send"}, {"tap": 1}]"#).unwrap();
        assert_eq!(check(&[dir.path().to_owned()], false).unwrap(), Code::Parse);
        std::fs::write(dir.path().join("a.slate"), "test \"a\" {\n  wiggle\n}\n").unwrap();
        assert_eq!(check(&[dir.path().join("a.slate")], false).unwrap(), Code::Parse);
        std::fs::write(dir.path().join("a.slate"), "test \"a\" {\n  tap #send\n}\n").unwrap();
        assert_eq!(check(&[dir.path().join("a.slate")], false).unwrap(), Code::Pass);
        std::fs::remove_file(dir.path().join("bad.json")).unwrap();
        assert_eq!(check(&[dir.path().to_owned()], false).unwrap(), Code::Pass);
        // A file of definitions for others to import is fine without tests.
        std::fs::write(dir.path().join("helpers.slate"), "fn f() {\n  tap #send\n}\n").unwrap();
        assert_eq!(check(&[dir.path().to_owned()], false).unwrap(), Code::Pass);
        std::fs::write(dir.path().join("helpers.slate"), "fn f() {\n  wiggle\n}\n").unwrap();
        assert_eq!(check(&[dir.path().join("helpers.slate")], false).unwrap(), Code::Parse);
        std::fs::remove_file(dir.path().join("helpers.slate")).unwrap();
        assert_eq!(check(&[dir.path().join("none")], false).unwrap(), Code::Parse);
        assert_eq!(check(&[dir.path().join("empty-dir-that-is-not-there")], false).unwrap(), Code::Parse);
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(check(&[empty.path().to_owned()], false).unwrap_err().code, Code::Parse);
        assert_eq!(check(&[dir.path().to_owned()], true).unwrap(), Code::Pass);
    }

    #[test]
    fn check_says_each_file_as_json() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good.slate");
        std::fs::write(&good, "test \"a\" {\n  tap #send\n  wait 1s\n}\n").unwrap();
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, r#"[{"tap": 1}]"#).unwrap();
        let helpers = dir.path().join("helpers.slate");
        std::fs::write(&helpers, "fn f() {\n  tap #send\n}\n").unwrap();
        let json = |file: &Path| serde_json::to_value(checked(file)).unwrap();
        assert_eq!(json(&good), json!({"file": good, "tests": 1, "steps": 2}));
        let bad = json(&bad);
        assert!(bad["problem"].as_str().unwrap().contains("tap"), "{bad}");
        assert_eq!(json(&helpers), json!({"file": helpers, "functions": 1, "steps": 0}));
    }

    #[test]
    fn slate_files_are_read_as_a_test_each_block_and_a_bad_one_stops_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let tests = "test \"login\" @smoke {\n  tap #a\n}\ntest \"inbox\" {\n  tap #b\n}\n";
        std::fs::write(dir.path().join("a.slate"), tests).unwrap();
        std::fs::write(dir.path().join("login.json"), "[]").unwrap();
        let read = read_all(&[dir.path().join("a.slate"), dir.path().join("login.json")]).unwrap();
        let names: Vec<&str> = read.iter().map(|test| test.name.as_str()).collect();
        assert_eq!(names, ["login", "inbox", "login-2"]);
        std::fs::write(dir.path().join("b.slate"), "test \"x\" {\n  tap\n}\n").unwrap();
        let problem = read_all(&[dir.path().join("a.slate"), dir.path().join("b.slate")]).unwrap_err();
        assert_eq!(problem.code, Code::Parse);
        assert!(problem.message.contains("b.slate:2:6: expected a selector"), "{}", problem.message);
    }

    #[test]
    fn files_a_test_file_imports_take_its_run_variables() {
        // Run from a folder with no slate.toml: the test file's own folder
        // declares app, and the file it imports from a folder below has none.
        let dir = tempfile::tempdir().unwrap();
        let both = dir.path().join("both");
        std::fs::create_dir_all(both.join("apps")).unwrap();
        std::fs::write(both.join("slate.toml"), "[vars.app]\n[vars.who]\n").unwrap();
        std::fs::write(both.join("apps/hello.slate"), "alias add = #${who}\n").unwrap();
        std::fs::write(both.join("apps/flutter.slate"), "alias add = #add\n").unwrap();
        let path = both.join("counter.slate");
        std::fs::write(&path, "import \"apps/${app}.slate\"\ntest \"t\" {\n  tap add\n}\n").unwrap();
        let vars = |pairs: &[(&str, &str)]| config::Flags {
            vars: pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect(),
            ..Default::default()
        };
        let flags = vars(&[("app", "hello"), ("who", "clicker")]);
        let mut fill = RunFill { explicit: None, flags: &flags, secrets: Vec::new(), watched: &mut Watched::default() };
        let test = read_all_with(std::slice::from_ref(&path), &mut fill).unwrap().remove(0);
        assert!(format!("{:?}", test.lines[0].item).contains("clicker"), "{:?}", test.lines[0]);

        // slate check reads each file the import can name.
        let read = super::read(&path).unwrap();
        assert_eq!(read.len(), 1);
        std::fs::write(both.join("apps/flutter.slate"), "alias add\n").unwrap();
        let said = super::read(&path).unwrap_err();
        assert!(said.contains("1:8: with app=flutter: "), "{said}");
        assert!(!said.contains("hello.slate"), "{said}");
    }

    #[test]
    fn tags_pick_the_tests_that_run() {
        let test = |name: &str, tags: &[&str]| Test {
            name: name.into(),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            ..test("[]")
        };
        let tests = vec![test("a", &["smoke"]), test("b", &["slow", "smoke"]), test("c", &[])];
        let names = |tags: &[&str], skip: &[&str]| {
            let owned = |tags: &[&str]| tags.iter().map(|tag| (*tag).to_owned()).collect::<Vec<_>>();
            picked(tests.clone(), &owned(tags), &owned(skip), &[])
                .map(|tests| tests.into_iter().map(|test| test.name).collect::<Vec<_>>())
        };
        assert_eq!(names(&[], &[]).unwrap(), ["a", "b", "c"]);
        assert_eq!(names(&["smoke"], &[]).unwrap(), ["a", "b"]);
        assert_eq!(names(&["smoke"], &["slow"]).unwrap(), ["a"]);
        assert_eq!(names(&[], &["smoke"]).unwrap(), ["c"]);
        let none = names(&["nightly"], &[]).unwrap_err();
        assert_eq!((none.code, none.message.as_str()), (Code::Config, "none of the 3 tests is tagged @nightly"));
        let named = |names: &[&str], tags: &[&str]| {
            let owned = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect::<Vec<_>>();
            picked(tests.clone(), &owned(tags), &[], &owned(names))
                .map(|tests| tests.into_iter().map(|test| test.name).collect::<Vec<_>>())
        };
        assert_eq!(named(&["A"], &[]).unwrap(), ["a"]);
        assert_eq!(named(&["a", "c"], &[]).unwrap(), ["a", "c"]);
        assert_eq!(
            named(&["c"], &["smoke"]).unwrap_err().message,
            "none of the 3 tests is tagged @smoke and named with \"c\""
        );
    }

    #[test]
    fn check_finds_selectors_an_app_server_cannot_take() {
        let lines =
            parse(r#"[{"scroll": {"node": "inbox", "until": {"select": "listitem last"}, "dy": 40}}]"#).unwrap();
        let test = Test {
            name: "s".into(),
            tags: Vec::new(),
            needs: Vec::new(),
            file: "s.json".into(),
            path: "s.json".into(),
            lines,
            expanded: None,
            functions: Default::default(),
            names: Default::default(),
            hooks: Default::default(),
            template: None,
            rows: None,
            row: None,
        };
        assert!(server_ready(&test).unwrap_err().starts_with("s.json:1: step 1: a selector in until"));
    }
}

mod rows;

#[cfg(test)]
mod env_tests;
#[cfg(test)]
mod fill_tests;
#[cfg(test)]
mod flow_tests;
#[cfg(test)]
mod hook_tests;
#[cfg(test)]
mod if_tests;
