//! Slate's test language: a `.slate` file of `test` blocks, each a list of
//! steps one to a line, and an `app` block naming the app to drive. No GPUI
//! in here: the `slate` command reads a file into [`Step`]s and plays them
//! as it plays a steps file.
//!
//! ```text
//! // Comments run to the end of the line.
//! app hello {
//!   run "target/release/examples/hello" "--flag"
//!   size 800x500
//! }
//!
//! test "typing and clicking" @smoke {
//!   wait for label "Built in render" within 3s
//!   type "Typed by node" into #message
//!   tap #clicker
//!   expect text(#clicker) == "Clicked 1 times"
//!   expect count(row in #rows) >= 20
//!   shot "after"
//! }
//! ```
//!
//! Every step a steps file has is a line here; [`statement`] lists them.
//! A file can also define functions, screens and aliases for its tests
//! ([`defs`]), and a test's lines can sit in blocks that loop, retry, time
//! out, handle a failure or set up what a check needs:
//!
//! ```text
//! fn send_to(who, subject = "Hi") {
//!   type who into #to
//!   type subject into #subject
//!   click #send
//! }
//!
//! test "blocks" {
//!   for who in ["ann", "bob"] {
//!     send_to(who)
//!   }
//!   for i in 1..3 {
//!     click #next
//!   }
//!   for row in row in #mail-list {
//!     expect row.label != ""
//!   }
//!   retry 2 times {
//!     click #refresh
//!     expect #fresh
//!   }
//!   timeout 5s {
//!     click #sync
//!     wait for #synced
//!   }
//!   click #save timeout 2s
//!   precondition {
//!     check {
//!       expect #signed-in
//!     }
//!     setup {
//!       click #sign-in
//!     }
//!   }
//!   on error {
//!     shot "failed"
//!   }
//!   if #banner is visible within 2s {
//!     tap #close
//!   } else if unread > 3 {
//!     click #mark-read
//!   } else {
//!     shot "quiet"
//!   }
//!   click #accounts
//!   wait for window "Accounts" within 3s
//!   in window "Accounts" {
//!     click #add-account
//!     shot "accounts"
//!     close window
//!   }
//! }
//! ```
//! An `in window` block's lines read and drive the window with that title
//! (or id, from `GET /tree`'s `windows`), and its shots, trees and compares
//! are of that window; the lines outside one are the app's main window's.
//!
//! Selectors are [`crate::select`]'s, written straight into the line. A
//! problem names its line and column, and every problem in the file is
//! found at once: a file with any is not run.
//!
//! `import "helpers.slate"` takes in another file's functions, screens and
//! aliases, and the ones it imports: a file of only those, no tests and no
//! app block. [`parse_with`] reads the files through a [`Loader`], and
//! takes a global file every test file imports first. An imported
//! function's lines keep their own file's numbers ([`Function::from`]).

mod condition;
mod cursor;
mod defs;
pub mod fill;
mod import_path;
mod judge;
#[cfg(test)]
mod judge_tests;
mod statement;
pub mod values;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::look::{Key, Look};
use crate::protocol::Size;
use crate::steps::Step;

use cursor::Cursor;
use defs::{Defs, Ref, Sig};
use values::{Expr, Names};

pub use fill::{Fill, Hole, RunVars, Values};

/// A `.slate` file, read.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub app: Option<App>,
    pub tests: Vec<Test>,
    /// The `fn` blocks its tests call.
    pub functions: Vec<Function>,
    /// The `before` and `after` blocks its tests play in, outermost first:
    /// the global file's, then the imported files' (a file's imports before
    /// it), then its own.
    pub hooks: Vec<Hook>,
    /// The screens, fields and aliases each line names, by line: the names
    /// are put into its selectors as the file is read, so this is what's left
    /// to say which was meant.
    pub names: BTreeMap<usize, Vec<Name>>,
}

/// A name a line used and what it stood for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Name {
    /// As the line wrote it: `inbox.compose`.
    pub name: String,
    pub kind: NameKind,
    /// The line that defines it.
    pub line: usize,
    /// The file that defines it, when that's one the test's file imports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The selector it stands for; a function has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameKind {
    Screen,
    /// A screen's field.
    Field,
    Alias,
    Function,
}

/// `fn name(param, param = default) {`: lines a test runs by calling it.
#[derive(Clone, Debug, PartialEq)]
pub struct Function {
    pub name: String,
    pub params: Vec<Param>,
    /// The line `fn` is on.
    pub line: usize,
    pub lines: Vec<Line>,
    /// The file it's in, when that's one the file read imports: its lines'
    /// numbers are that file's.
    pub from: Option<Arc<Imported>>,
}

/// `before all {`, `before each {`, `after each {` or `after all {`: lines
/// played around a file's tests.
#[derive(Clone, Debug, PartialEq)]
pub struct Hook {
    pub when: When,
    /// The line `before` or `after` is on.
    pub line: usize,
    pub lines: Vec<Line>,
    /// The file it's in, when that's one the file read imports: its lines'
    /// numbers are that file's.
    pub from: Option<Arc<Imported>>,
    /// From the global file, or a file it imports: its `all` blocks go
    /// around the whole run, not each file's tests.
    pub global: bool,
    /// A `before all` block's variables, known after it: what the tests and
    /// the other hooks it goes around read. Empty for the other blocks.
    pub lets: Vec<String>,
}

/// When a hook plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// Before the first of the tests it goes around.
    BeforeAll,
    /// Before each test.
    BeforeEach,
    /// After each test, passed or not.
    AfterEach,
    /// After the last of the tests it goes around.
    AfterAll,
}

impl When {
    /// As a file writes it: `before each`.
    pub fn as_str(self) -> &'static str {
        match self {
            When::BeforeAll => "before all",
            When::BeforeEach => "before each",
            When::AfterEach => "after each",
            When::AfterAll => "after all",
        }
    }

    /// Whether it plays around each test, and sees it as `test`.
    pub fn each(self) -> bool {
        matches!(self, When::BeforeEach | When::AfterEach)
    }
}

/// A file another imports, as its functions keep it.
#[derive(Clone, Debug, PartialEq)]
pub struct Imported {
    /// The file's name, as the [`Loader`] gave it.
    pub file: String,
    /// The screens, fields and aliases its lines name, by line.
    pub names: BTreeMap<usize, Vec<Name>>,
}

/// A file `import "path"` names, read.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// What problems and reports call it, and what tells files apart: one
    /// name imported twice is read once.
    pub name: String,
    pub text: String,
}

/// Reads the files a `.slate` file imports.
pub trait Loader {
    /// The file `import "path"` names, written in the file called `from`.
    fn load(&mut self, from: &str, path: &str) -> Result<Source, String>;

    /// The run variables the file called `name` may name as `${name}`. None
    /// by default.
    fn run_vars(&mut self, name: &str) -> RunVars {
        let _ = name;
        RunVars::default()
    }

    /// The names of the files and folders in `folder`, a path written in
    /// the file called `from` like an import's: for an import whose path
    /// has a run variable that isn't filled in, which stands for each name
    /// that fits. None by default.
    fn entries(&mut self, from: &str, folder: &str) -> Vec<String> {
        let _ = (from, folder);
        Vec::new()
    }
}

/// A file read on its own: it imports nothing.
struct NoImports;

impl Loader for NoImports {
    fn load(&mut self, _: &str, _: &str) -> Result<Source, String> {
        Err("this file is read on its own here, so it can't import another".into())
    }
}

/// A function's parameter, and the value it takes when a call leaves it out.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    pub default: Option<Expr>,
}

/// `name(value, ...)`: a function called.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub name: String,
    pub args: Vec<Expr>,
    /// The line's code, for reports.
    pub code: String,
    /// `let name = f(...)`: the variable the function's `return` goes in.
    pub bind: Option<String>,
}

/// `return value`, or `return` alone: a function ends, giving the value.
#[derive(Clone, Debug, PartialEq)]
pub struct Return {
    pub value: Option<Expr>,
    /// The line's code, for reports.
    pub code: String,
}

/// Lines in a block, and what the block does with them.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub flow: Flow,
    /// The block's first line, without its `{`, for reports.
    pub code: String,
    /// Its lines. A precondition's are its check block, then its setup.
    pub lines: Vec<Line>,
}

/// What a block does.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "a file has tens of blocks, not thousands")]
pub enum Flow {
    /// `for name in ... {`: its lines for each item, `name` the item.
    For { var: String, over: Over },
    /// `retry 3 times {`: its lines again, up to that many more times, until
    /// they pass.
    Retry(u32),
    /// `timeout 5s {`: its lines fail when they take longer (in ms). A line
    /// ending `timeout 2s` is a block of that line.
    Timeout(u64),
    /// `on error {`: when a line of the block it's in fails, its lines run,
    /// and the failure stands.
    OnError,
    /// `precondition {`: when its check fails, its setup runs and the check
    /// must then pass.
    Precondition,
    /// A precondition's `check {`.
    Check,
    /// A precondition's `setup {`.
    Setup,
    /// `if <condition> {` and its `} else if <condition> {` and `} else {`
    /// blocks: its lines are a [`Flow::Branch`] block for each, and the
    /// first whose condition holds plays.
    If,
    /// One of an `if`'s branches: what it asks, nothing for `else`.
    Branch(Option<Guard>),
    /// `in window "Accounts" {`: its lines read and drive the window with
    /// that title or id.
    Window(String),
}

/// What an `if` or `else if` asks: a check on a node or a condition on
/// values, as `expect` takes them. A check reads the tree once, or with
/// `within` again until it holds or that many milliseconds pass; one that
/// doesn't hold is no, not a failure.
#[derive(Clone, Debug, PartialEq)]
pub struct Guard {
    pub ask: Ask,
    pub within: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// `#banner is visible`: a check on a node.
    Node(crate::check::Check),
    /// `unread > 3`: a condition on values.
    Value(values::Cond),
}

/// What a `for` goes over.
#[derive(Clone, Debug, PartialEq)]
pub enum Over {
    /// A list: a list value, or the nodes a selector or `find` matches.
    Value(Expr),
    /// `low..high`: whole numbers, both ends in.
    Range(Expr, Expr),
}

/// The `app` block: what to launch, the way slate.toml's `[app]` says it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    /// The name after `app`, when it has one.
    pub name: Option<String>,
    /// The line `app` is on.
    pub line: usize,
    /// `run "path" "arg"...`: the program (a path from the file's folder, or
    /// a name on the PATH) and its arguments.
    pub run: Option<(String, Vec<String>)>,
    /// `size 1280x820`.
    pub size: Option<Size>,
    /// `port 9000`.
    pub port: Option<u16>,
    /// `shown`: the window shows instead of staying hidden.
    pub shown: Option<bool>,
    /// `reuse`: an instance left running is driven again.
    pub reuse: Option<bool>,
    /// `env NAME "value"`.
    pub env: Vec<(String, String)>,
    /// `time`, `zone`, `appearance`, `accent`, `text_size` and `locale`.
    pub look: Look,
}

/// A `test "name" @tag needs a, b {` block.
#[derive(Clone, Debug, PartialEq)]
pub struct Test {
    /// As written: a data-driven test's `${…}` left in, to fill from each row.
    pub name: String,
    pub tags: Vec<String>,
    /// `needs a, b`: what the run's environment must provide for the test
    /// to play (`docs/environments.md`).
    pub needs: Vec<String>,
    /// The line `test` is on.
    pub line: usize,
    pub lines: Vec<Line>,
    /// `test "name" for row in <value> {`: the test is played once for each
    /// item of the value, `row` the item.
    pub rows: Option<Rows>,
}

/// `for row in <value>` on a test's line: what makes one test of each item.
/// The run works the value out before any test plays (no app is up, so it
/// can't read a tree) and names each test from its `${…}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Rows {
    /// The line `test` is on.
    pub line: usize,
    /// The item's name in the test's lines and its name.
    pub var: String,
    pub over: Over,
    /// The test's name with a token where each of `holes` is.
    pub name: String,
    /// The `${…}` in the test's name, each filled from the item.
    pub holes: Vec<Hole>,
}

/// What one line of a test does, and the line.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub action: Action,
    pub line: usize,
}

/// A step for the app, or a recording the runner starts or stops, or how it
/// settles.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "a test has tens of lines, not thousands")]
pub enum Action {
    Step(Step),
    /// `record "name"`, `record "name" as gif`.
    Record {
        name: String,
        format: Option<Video>,
    },
    /// `stop record "name"`.
    StopRecord(String),
    /// `settle off` or `settle on`: whether the runner waits for the app to
    /// be idle after each step that acts, from here to the end of the test.
    Settle(bool),
    /// A line with values in it: `let`, or an `expect`, `wait for`, `type`
    /// or `set` on one. The runner works it out as the test plays.
    Value(values::Eval),
    /// A function called.
    Call(Call),
    /// Lines in a block.
    Block(Block),
    /// `return`, in a function.
    Return(Return),
    /// An action with `${…}` in it, filled in as it plays.
    Fill(Fill),
}

/// How a recording is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Video {
    Gif,
    Mp4,
}

/// A problem in a `.slate` file, at a line and column (both from 1, the
/// column in characters).
#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    pub line: usize,
    pub column: usize,
    pub message: String,
    /// The line it's on, for pointing.
    source: String,
}

impl Error {
    /// `line:column: message`, then the line with a caret under the column.
    pub fn pointed(&self) -> String {
        let source = self.source.replace('\t', " ");
        format!("{self}\n  {source}\n  {}^", " ".repeat(self.column - 1))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for Error {}

/// Reads a `.slate` file's text, giving every problem in it. It can't
/// import: [`parse_with`] reads a file that does.
pub fn parse(text: &str) -> Result<File, Vec<Error>> {
    parse_with("", text, None, &mut NoImports)
}

/// Reads a `.slate` file's text, called `name`, and the files it imports
/// through `loader`, giving every problem in it. `global` is a file it
/// imports before its own: the project's global file. A problem in a file
/// it imports is told at the line that imports it.
///
/// A file read before its run variables are filled in (by `slate check`)
/// may import `"apps/${app}.slate"`: `${app}` stands for each name that
/// fits, and the file is read once with each, one variable's values at a
/// time. A problem only some of them have says which: `with app=hello: …`.
pub fn parse_with(name: &str, text: &str, global: Option<Source>, loader: &mut dyn Loader) -> Result<File, Vec<Error>> {
    let mut importer = Importer::new(loader, name, import_path::Values::new());
    let (file, _, errors) = read(text, None, global.clone(), &mut importer);
    let (bound, seen) = (importer.bound, importer.seen);
    let varied: Vec<&String> = seen.iter().filter(|(_, values)| values.len() > 1).map(|(name, _)| name).collect();
    if varied.is_empty() {
        return if errors.is_empty() { Ok(file) } else { Err(errors) };
    }
    let label = |bound: &import_path::Values| {
        varied
            .iter()
            .filter_map(|name| bound.get(*name).map(|value| format!("{name}={value}")))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut reads = vec![(label(&bound), errors)];
    for var in &varied {
        for value in seen[*var].iter().filter(|value| bound.get(*var) != Some(*value)) {
            let pinned = import_path::Values::from([((*var).clone(), value.clone())]);
            let mut importer = Importer::new(loader, name, pinned);
            let (_, _, errors) = read(text, None, global.clone(), &mut importer);
            reads.push((label(&importer.bound), errors));
        }
    }
    let errors = merge(reads);
    if errors.is_empty() { Ok(file) } else { Err(errors) }
}

/// The problems of each read of a file, a problem every read has once as it
/// is, the others each labelled with the reads that have it.
fn merge(reads: Vec<(String, Vec<Error>)>) -> Vec<Error> {
    let mut merged: Vec<(Error, Vec<String>)> = Vec::new();
    for (label, errors) in &reads {
        for error in errors {
            match merged.iter_mut().find(|(had, _)| had == error) {
                Some((_, labels)) if labels.last() != Some(label) => labels.push(label.clone()),
                Some(_) => {}
                None => merged.push((error.clone(), vec![label.clone()])),
            }
        }
    }
    merged
        .into_iter()
        .map(|(error, labels)| {
            if labels.len() == reads.len() {
                error
            } else {
                Error { message: format!("with {}: {}", labels.join(" or "), error.message), ..error }
            }
        })
        .collect()
}

/// What an imported file gives the files that import it.
struct Library {
    defs: Defs,
    functions: Vec<Function>,
    /// Its hooks and its imports', outermost first.
    hooks: Vec<Hook>,
    /// Its problems, each `name:line:column: …`. What it defines still
    /// counts, so a file that imports it is told of them once, at the import.
    problems: Vec<String>,
}

/// Reads the files a file imports, and the files those do, each once.
struct Importer<'l> {
    loader: &'l mut dyn Loader,
    /// Each file read, by name, or its problems.
    read: HashMap<String, Result<Rc<Library>, Vec<String>>>,
    /// The files being read, the first the one asked for.
    reading: Vec<String>,
    /// The value each run variable in an import's path has in this read.
    bound: import_path::Values,
    /// The values each could have had: one name of a file that fits each.
    seen: BTreeMap<String, BTreeSet<String>>,
}

impl<'l> Importer<'l> {
    /// Reads the file called `name`, with `bound` the values of run
    /// variables its imports' paths name.
    fn new(loader: &'l mut dyn Loader, name: &str, bound: import_path::Values) -> Self {
        Importer { loader, read: HashMap::new(), reading: vec![name.to_owned()], bound, seen: BTreeMap::new() }
    }

    /// The file `import "path"` names in the file being read. A run
    /// variable in `path` (one `run` has, not filled in) is its value in
    /// this read, or else the first name that fits.
    fn import(&mut self, path: &str, run: &RunVars) -> Result<Rc<Library>, Vec<String>> {
        let from = self.reading.last().cloned().unwrap_or_default();
        let path = if path.contains("${") { self.fill(&from, path, run)? } else { path.to_owned() };
        let source = self.loader.load(&from, &path).map_err(|problem| vec![problem])?;
        self.library(source)
    }

    /// `path` with its run variables filled in, each value it takes kept.
    fn fill(&mut self, from: &str, path: &str, run: &RunVars) -> Result<String, Vec<String>> {
        let found = import_path::files(&mut *self.loader, from, path, run, &self.bound)?;
        let Some((first, values)) = found.first().cloned() else {
            return Err(vec![format!(
                "no file fits {path}: a run variable in an import's path stands for the name of each file that fits"
            )]);
        };
        for (name, value) in found.into_iter().flat_map(|(_, values)| values) {
            self.seen.entry(name).or_default().insert(value);
        }
        self.bound.extend(values);
        Ok(first)
    }

    fn library(&mut self, source: Source) -> Result<Rc<Library>, Vec<String>> {
        let name = source.name;
        if let Some(at) = self.reading.iter().position(|reading| *reading == name) {
            let circle: Vec<&str> =
                self.reading[at..].iter().map(String::as_str).chain(std::iter::once(name.as_str())).collect();
            return Err(vec![format!(
                "{name} imports itself ({}): files can't import in a circle",
                circle.join(" → ")
            )]);
        }
        if let Some(read) = self.read.get(&name) {
            return read.clone();
        }
        self.reading.push(name.clone());
        let read = read(&source.text, Some(Rc::from(name.as_str())), None, self);
        self.reading.pop();
        let (file, defs, errors) = read;
        let from = Arc::new(Imported { file: name.clone(), names: file.names });
        let functions = file
            .functions
            .into_iter()
            .map(|function| Function { from: function.from.or_else(|| Some(from.clone())), ..function })
            .collect();
        let hooks = file
            .hooks
            .into_iter()
            .map(|hook| Hook { from: hook.from.or_else(|| Some(from.clone())), ..hook })
            .collect();
        let problems = errors.iter().map(|error| format!("{name}:{error}")).collect();
        let library = Ok(Rc::new(Library { defs, functions, hooks, problems }));
        self.read.insert(name, library.clone());
        library
    }
}

/// Reads a file: the one asked for, or one it imports (`library`, by name).
/// Gives what it defines too, for a file that imports it, and its problems.
fn read(
    text: &str,
    library: Option<Rc<str>>,
    global: Option<Source>,
    importer: &mut Importer,
) -> (File, Defs, Vec<Error>) {
    let name = importer.reading.last().cloned().unwrap_or_default();
    let run = importer.loader.run_vars(&name);
    let written: Vec<&str> = text.lines().collect();
    let (mut holes, lift_errors) = fill::lift(text, run.clone());
    let lifted = std::mem::take(&mut holes.text);
    let text = lifted.as_str();
    let mut first = Reader::new(text, Defs::of(library.clone()));
    first.defs.run = run;
    let mut imported = Vec::new();
    let mut hooks = Vec::new();
    if let Some(global) = global {
        let name = global.name.clone();
        let problems = match importer.library(global) {
            Ok(found) => {
                imported.extend(found.functions.iter().cloned());
                hooks.extend(found.hooks.iter().map(|hook| Hook { global: true, ..hook.clone() }));
                let mut problems = found.problems.clone();
                problems.extend(first.defs.import(&found.defs));
                problems
            }
            Err(problems) => problems,
        };
        for problem in problems {
            let error = first.line_error(1, format!("the global file {name}: {problem}"));
            first.errors.push(Error { column: 1, ..error });
        }
    }
    // What the file imports, then its own screens, aliases and functions,
    // for every test to use.
    first.imports(importer, &holes, &mut imported, &mut hooks);
    first.lines = text.lines().enumerate().peekable();
    first.definitions();
    let mut reader = Reader::new(text, first.defs);
    reader.errors = first.errors;
    reader.holes = holes;
    let mut file =
        File { app: None, tests: Vec::new(), functions: Vec::new(), hooks: Vec::new(), names: BTreeMap::new() };
    // The before all blocks first, the outer files' then the file's own:
    // their variables are known to every test and hook, wherever they are.
    for hook in hooks.iter().filter(|hook| hook.when == When::BeforeAll) {
        reader.keep(hook);
    }
    while let Some(mut cursor) = reader.next_line() {
        if !before_all(&mut cursor) {
            if starts_block(cursor.code()) {
                reader.skip_block();
            }
            continue;
        }
        if let Some(hook) = reader.hook(cursor) {
            if let Some(first) = file.hooks.first() {
                let message = format!("a file has one before all block, and it's on line {}", first.line);
                reader.errors.push(reader.line_error(hook.line, message));
            }
            reader.keep(&hook);
            file.hooks.push(hook);
        }
    }
    reader.lines = text.lines().enumerate().peekable();
    while let Some(mut cursor) = reader.next_line() {
        // Read already.
        if before_all(&mut cursor) {
            reader.skip_block();
            continue;
        }
        match cursor.peek_word() {
            // Read already.
            Some("import") => {}
            Some(word @ ("test" | "app")) if library.is_some() => {
                let what = if word == "test" { "a test" } else { "the app block" };
                reader.errors.push(cursor.error(format!(
                    "{what} goes in a file that's run, not one that's imported: this file holds fn, screen, alias and import"
                )));
                if cursor.code().ends_with('{') {
                    reader.skip_block();
                }
            }
            // Read already.
            Some("screen") => {
                if cursor.code().ends_with('{') {
                    reader.skip_block();
                }
            }
            Some("alias") => {}
            Some("fn") => {
                if let Some(function) = reader.function(cursor) {
                    file.functions.push(function);
                }
            }
            Some("before" | "after") => {
                if let Some(hook) = reader.hook(cursor) {
                    if let Some(first) = file.hooks.iter().find(|other| other.when == hook.when) {
                        let message =
                            format!("a file has one {} block, and it's on line {}", hook.when.as_str(), first.line);
                        reader.errors.push(reader.line_error(hook.line, message));
                    }
                    file.hooks.push(hook);
                }
            }
            Some("test") => {
                if let Some(test) = reader.test(cursor) {
                    if let Some(first) = file.tests.iter().find(|other| other.name == test.name) {
                        let message = format!("there's already a test called {:?}, on line {}", test.name, first.line);
                        reader.errors.push(name_error(text, test.line, message));
                    }
                    file.tests.push(test);
                }
            }
            Some("app") => {
                let line = cursor.line();
                if let Some(app) = reader.app(cursor) {
                    match &file.app {
                        Some(first) => reader.errors.push(Error {
                            column: 1,
                            ..name_error(
                                text,
                                line,
                                format!("a file has one app block, and it's on line {}", first.line),
                            )
                        }),
                        None => file.app = Some(app),
                    }
                }
            }
            _ => {
                let error = if cursor.code() == "}" {
                    cursor.error("this } closes nothing")
                } else {
                    cursor.expected(
                        "a test (test \"name\" {), the app block (app {), fn, screen, alias, import, or before or after (before each {)",
                    )
                };
                reader.errors.push(error);
            }
        }
    }
    for (line, message) in recursion(&file.functions) {
        reader.errors.push(reader.line_error(line, message));
    }
    file.functions.extend(imported);
    for (name, error) in std::mem::take(&mut reader.valued) {
        let gives =
            file.functions.iter().find(|function| function.name == name).map(|function| gives_value(&function.lines));
        if gives == Some(false) {
            reader.errors.push(error);
        }
    }
    hooks.append(&mut file.hooks);
    file.hooks = hooks;
    file.names = reader.defs.refs.used();
    // What the run fills in itself stays as written.
    let holes = &reader.holes;
    if let Some(app) = &mut file.app {
        app.env.iter_mut().for_each(|(_, value)| holes.restore(value));
        if let Some((program, args)) = &mut app.run {
            holes.restore(program);
            args.iter_mut().for_each(|arg| holes.restore(arg));
        }
    }
    file.tests.iter_mut().for_each(|test| holes.restore(&mut test.name));
    // The lift's own are at the text as written already.
    let mut errors = lift_errors;
    errors.append(&mut reader.holes.found);
    errors.extend(reader.holes.untaken());
    errors.extend(reader.errors.drain(..).map(|error| reader.holes.place(error)));
    // What checks judge is followed through the calls, so only from the file
    // that's run.
    if library.is_none() {
        errors.extend(judge::judge(&file).into_iter().map(|found| {
            let source = written.get(found.line.saturating_sub(1)).copied().unwrap_or_default();
            let column = source.chars().take_while(|c| c.is_whitespace()).count() + 1;
            Error { line: found.line, column, message: found.message, source: source.to_owned() }
        }));
    }
    errors.sort_by_key(|error| (error.line, error.column));
    errors.dedup();
    (file, reader.defs, errors)
}

/// Whether `lines` have a `return` with a value, in blocks too.
fn gives_value(lines: &[Line]) -> bool {
    fn gives(action: &Action) -> bool {
        match action {
            Action::Return(Return { value, .. }) => value.is_some(),
            Action::Block(block) => gives_value(&block.lines),
            Action::Fill(fill) => gives(&fill.action),
            _ => false,
        }
    }
    lines.iter().any(|line| gives(&line.action))
}

/// The calls in `lines`, in blocks too: each function's name and line.
fn calls(lines: &[Line]) -> Vec<(&str, usize)> {
    let mut found = Vec::new();
    for line in lines {
        match &line.action {
            Action::Call(call) => found.push((call.name.as_str(), line.line)),
            Action::Block(block) => found.extend(calls(&block.lines)),
            Action::Fill(fill) => match &*fill.action {
                Action::Call(call) => found.push((call.name.as_str(), line.line)),
                Action::Block(block) => found.extend(calls(&block.lines)),
                _ => {}
            },
            _ => {}
        }
    }
    found
}

/// A problem for each function that calls itself, through others or not:
/// at its call that comes back round.
fn recursion(functions: &[Function]) -> Vec<(usize, String)> {
    let graph: HashMap<&str, Vec<(&str, usize)>> =
        functions.iter().map(|function| (function.name.as_str(), calls(&function.lines))).collect();
    let mut problems = Vec::new();
    for function in functions {
        let name = function.name.as_str();
        for (callee, line) in &graph[name] {
            if *callee == name {
                problems.push((*line, format!("{name} calls itself: a function can't")));
                break;
            }
            // The way from the callee back to `name`, if there is one: each
            // function found, and the one that called it.
            let mut parent: HashMap<&str, &str> = HashMap::from([(*callee, "")]);
            let mut queue = std::collections::VecDeque::from([*callee]);
            let mut last = None;
            'search: while let Some(at) = queue.pop_front() {
                for (next, _) in graph.get(at).into_iter().flatten() {
                    if *next == name {
                        last = Some(at);
                        break 'search;
                    }
                    if !parent.contains_key(next) {
                        parent.insert(next, at);
                        queue.push_back(next);
                    }
                }
            }
            if let Some(mut at) = last {
                let mut trail = vec![at];
                while at != *callee {
                    at = parent[at];
                    trail.push(at);
                }
                trail.reverse();
                let path: Vec<&str> = std::iter::once(name).chain(trail).chain(std::iter::once(name)).collect();
                problems.push((*line, format!("{name} calls itself ({}): a function can't", path.join(" → "))));
                break;
            }
        }
    }
    problems
}

/// An error pointing at a test's name on its line.
fn name_error(text: &str, line: usize, message: String) -> Error {
    let source = text.lines().nth(line - 1).unwrap_or_default();
    let column = source.find('"').map_or(1, |at| source[..at].chars().count() + 1);
    Error { line, column, message, source: source.to_owned() }
}

struct Reader<'a> {
    text: &'a str,
    lines: std::iter::Peekable<std::iter::Enumerate<std::str::Lines<'a>>>,
    errors: Vec<Error>,
    defs: Defs,
    /// Hidden variables made for calls inside calls and `return f(...)`.
    temps: usize,
    /// Each call whose value a line takes, and the problem if it has none.
    valued: Vec<(String, Error)>,
    /// The `${…}` the file's lines have.
    holes: fill::Lifted,
    /// The variables the before all blocks read so far leave, and where
    /// each is set.
    kept: Vec<Kept>,
}

/// A variable a `before all` block sets, which the tests after it read.
struct Kept {
    name: String,
    /// `the before all block (line 2)`, `global.slate's before all block (line 2)`.
    by: String,
}

/// Where a test's or a function's lines are read.
struct Ctx {
    /// The variables so far.
    names: Names,
    /// In an `on error` block, where another can't go.
    handler: bool,
    /// In a function, where `return` can go.
    in_fn: bool,
}

/// The words that start a block in a test or a function.
const BLOCKS: &[&str] = &["for", "retry", "timeout", "on", "precondition", "check", "setup", "if", "in"];

impl<'a> Reader<'a> {
    fn new(text: &'a str, defs: Defs) -> Self {
        Self {
            text,
            lines: text.lines().enumerate().peekable(),
            errors: Vec::new(),
            defs,
            temps: 0,
            valued: Vec::new(),
            holes: Default::default(),
            kept: Vec::new(),
        }
    }
    /// A problem with a whole line, pointing where its code starts.
    fn line_error(&self, line: usize, message: String) -> Error {
        let source = self.text.lines().nth(line - 1).unwrap_or_default();
        let column = source[..source.len() - source.trim_start().len()].chars().count() + 1;
        Error { line, column, message, source: source.to_owned() }
    }

    /// The next line with code on it.
    fn next_line(&mut self) -> Option<Cursor<'a>> {
        for (index, line) in self.lines.by_ref() {
            let mut cursor = Cursor::with_refs(index + 1, line, self.defs.refs.clone());
            if !cursor.at_end() {
                return Some(cursor);
            }
        }
        None
    }

    /// A block's opening `{`, at the end of its first line.
    fn open(&mut self, cursor: &mut Cursor, what: &str) -> bool {
        if cursor.eat_mark("{") {
            if cursor.at_end() {
                return true;
            }
            self.errors.push(cursor.error("a block's lines go after its {, each on its own line"));
            return false;
        }
        let error = if !cursor.at_end() {
            cursor.expected(&format!("{what}, then {{ at the end of the line"))
        } else {
            cursor.error(format!("{what} goes before a {{ at the end of the line, its steps on the lines after"))
        };
        self.errors.push(error);
        false
    }

    /// A block's lines up to its `}`: each one read by `line`.
    fn body(&mut self, start: usize, what: &str, line: impl FnMut(&mut Self, Cursor<'a>)) {
        self.body_until(start, what, false, line);
    }

    /// A block's lines up to its `}`, each one read by `line`. With
    /// `branches` (an `if`'s), a `} else` line ends it too and is given back.
    fn body_until(
        &mut self,
        start: usize,
        what: &str,
        branches: bool,
        mut line: impl FnMut(&mut Self, Cursor<'a>),
    ) -> Option<Cursor<'a>> {
        loop {
            let Some(mut cursor) = self.next_line() else {
                self.errors.push(self.line_error(start, format!("{what} has no closing }}")));
                return None;
            };
            if cursor.code() == "}" {
                return None;
            }
            if else_line(cursor.code()) {
                if branches {
                    return Some(cursor);
                }
                // Its } closes this block; the else's lines are left out.
                self.errors.push(cursor.error(format!("{what} isn't an if block, so no else goes after it")));
                if cursor.code().ends_with('{') {
                    self.skip_block();
                }
                return None;
            }
            // A block that never closes would take every block after it.
            if starts_block(cursor.code()) {
                self.errors.push(cursor.error(format!("{what} (line {start}) has no closing }} before this")));
                return None;
            }
            line(self, cursor);
        }
    }

    /// Skips the lines of a block whose first line didn't read: up to its
    /// `}` (past the blocks inside it), or to the next block.
    fn skip_block(&mut self) {
        let mut depth = 0;
        while let Some((_, line)) = self.lines.peek() {
            let code = line[..cursor::code_end(line)].trim();
            if starts_block(code) {
                return;
            }
            self.lines.next();
            // `} else {` closes a branch and opens the next.
            if else_line(code) {
                continue;
            }
            if code == "}" {
                if depth == 0 {
                    return;
                }
                depth -= 1;
            } else if code.ends_with('{') {
                depth += 1;
            }
        }
    }

    fn test(&mut self, mut cursor: Cursor<'a>) -> Option<Test> {
        let line = cursor.line();
        cursor.expect("test").ok()?;
        let header = self.test_header(&mut cursor);
        let mut ctx = Ctx { names: Names::default(), handler: false, in_fn: false };
        let mut rows = None;
        let opened = match header {
            Some(_) if cursor.peek_word() == Some("for") => match self.rows(&mut cursor, &mut ctx) {
                Ok(found) => {
                    rows = Some(found);
                    true
                }
                Err(error) => {
                    self.errors.push(error);
                    // Its name's `${…}` are told no more: the line has its problem.
                    let _ = self.holes.take(line, &|_| true);
                    false
                }
            },
            Some(_) => self.open(&mut cursor, "a test's name, tags and needs"),
            None => false,
        };
        let (name, tags, needs) = match header {
            Some(header) if opened => header,
            _ => {
                self.skip_block();
                return None;
            }
        };
        let rows = rows.map(|(var, over)| self.row_name(line, &name, var, over));
        // As written, `${…}` and all: two tests can't be called the same.
        let mut name = name;
        self.holes.restore(&mut name);
        // The before all blocks' values, and the row's item.
        for kept in &self.kept {
            ctx.names.add(&kept.name);
        }
        let lines = self.lines(line, "this test", &mut ctx);
        if let Err((line, message)) = statement::check_names(&lines) {
            self.errors.push(self.line_error(line, message));
        }
        Some(Test { name, tags, needs, line, lines, rows })
    }

    /// `for row in <value> {` after a test's name and tags: the item's name
    /// and the value, the name put in `ctx` for the test's lines.
    fn rows(&mut self, cursor: &mut Cursor<'a>, ctx: &mut Ctx) -> Result<(String, Over), Error> {
        let opens = cursor.cut_brace();
        cursor.expect("for")?;
        let at = cursor.here();
        let (var, over) = for_header(cursor, ctx, &self.defs, &self.kept)?;
        cursor.end()?;
        if !opens {
            return Err(cursor.error(
                "a test's steps go in a { … } block: end the line with {, like test \"signs in as ${u.name}\" for u in users {",
            ));
        }
        const SAYS: &str = "a test's rows are worked out before the app starts, so they can't read its tree: \
                            give a list, a range, file json \"rows.json\" or shell json \"…\"";
        let reads = match &over {
            Over::Value(Expr::Find { .. }) => true,
            Over::Value(value) => value.reads_tree(),
            Over::Range(low, high) => low.reads_tree() || high.reads_tree(),
        };
        // A before all block's value reads as a selector here: it isn't set yet.
        let source = cursor.since(at);
        let source = source.split_once(" in ").map_or(source, |(_, over)| over);
        // Its words outside quotes: every other piece between `"`s is quoted.
        let words =
            || source.split('"').step_by(2).flat_map(|code| code.split(|c: char| !(c.is_alphanumeric() || c == '_')));
        if let Some(kept) = self.kept.iter().find(|kept| words().any(|word| word == kept.name)) {
            return Err(cursor.error_at(
                at,
                format!(
                    "a test's rows are worked out before the before all blocks run, so they can't use `{}` ({})",
                    kept.name, kept.by
                ),
            ));
        }
        if reads {
            return Err(cursor.error_at(at, SAYS));
        }
        Ok((var, over))
    }

    /// The test's name, called `name` on `line`, with the `${…}` its rows
    /// fill: each names the row's item or a run variable.
    fn row_name(&mut self, line: usize, name: &str, var: String, over: Over) -> Rows {
        let holes = self.holes.take(line, &|name| name == var).unwrap_or_default();
        let (inside, outside): (Vec<Hole>, Vec<Hole>) = holes.into_iter().partition(|hole| name.contains(&hole.token));
        for hole in outside {
            if matches!(&hole.path, Expr::Text(_)) {
                continue;
            }
            let message = format!(
                "{}: the rows' value can't use `{var}`, which is each of its items; ${{…}} with it goes in the test's name and lines",
                hole.written()
            );
            self.errors.push(self.line_error(line, message));
        }
        Rows { line, var, over, name: name.to_owned(), holes: inside }
    }

    /// Before the rest: each `import "path"`, its file read and what it
    /// defines taken in, its functions put in `functions` and its hooks in
    /// `hooks`. `holes` puts back the `${…}` a path has.
    fn imports(
        &mut self,
        importer: &mut Importer,
        holes: &fill::Lifted,
        functions: &mut Vec<Function>,
        hooks: &mut Vec<Hook>,
    ) {
        while let Some(mut cursor) = self.next_line() {
            if cursor.peek_word() != Some("import") {
                if starts_block(cursor.code()) {
                    self.skip_block();
                }
                continue;
            }
            cursor.eat("import");
            let at = cursor.here();
            let path =
                cursor.string("the file's path in quotes, like import \"helpers.slate\"").and_then(|mut path| {
                    cursor.end()?;
                    holes.restore(&mut path);
                    Ok(path)
                });
            let problems = match path {
                Err(error) => {
                    self.errors.push(error);
                    continue;
                }
                Ok(path) => match importer.import(&path, &self.defs.run) {
                    Ok(found) => {
                        functions.extend(
                            found
                                .functions
                                .iter()
                                .filter(|function| {
                                    !functions
                                        .iter()
                                        .any(|had: &Function| had.name == function.name && had.from == function.from)
                                })
                                .cloned()
                                .collect::<Vec<_>>(),
                        );
                        // A file imported twice plays its hooks once.
                        let new: Vec<Hook> = found
                            .hooks
                            .iter()
                            .filter(|hook| !hooks.iter().any(|had| had.when == hook.when && had.from == hook.from))
                            .cloned()
                            .collect();
                        hooks.extend(new);
                        let mut problems = found.problems.clone();
                        problems.extend(self.defs.import(&found.defs));
                        problems
                    }
                    Err(problems) => problems,
                },
            };
            for problem in problems {
                self.errors.push(cursor.error_at(at, problem));
            }
        }
    }

    /// The first pass: the file's screens, aliases and functions' names and
    /// parameters, so every test and function can use them wherever they
    /// are. Their problems are this pass's; the rest is read after.
    fn definitions(&mut self) {
        while let Some(mut cursor) = self.next_line() {
            let result = match cursor.peek_word() {
                Some("screen") => self.screen(&mut cursor),
                Some("alias") => self.alias(&mut cursor),
                Some("fn") => {
                    let line = cursor.line();
                    cursor.eat("fn");
                    // A header with a problem says so when the function is read.
                    if let Ok((at, name, params)) = fn_header(&mut cursor) {
                        match self.defs.claim(&name, "function", line) {
                            Ok(()) => {
                                self.defs.functions.insert(name, Sig { params });
                            }
                            Err(problem) => self.errors.push(cursor.error_at(at, problem)),
                        }
                    }
                    self.skip_block();
                    Ok(())
                }
                Some("test" | "app" | "before" | "after") => {
                    self.skip_block();
                    Ok(())
                }
                _ => Ok(()),
            };
            if let Err(error) = result {
                self.errors.push(error);
            }
        }
    }

    /// `name, other = selector`: the names, the selector and whether a block
    /// of fields opens after it.
    fn named_selector(
        &mut self,
        cursor: &mut Cursor<'a>,
        what: &str,
    ) -> Result<(Vec<(usize, String)>, crate::select::Selector), Error> {
        let mut names = Vec::new();
        loop {
            let at = cursor.here();
            names.push((at, cursor.word(what)?.to_owned()));
            if !cursor.eat_mark(",") {
                break;
            }
        }
        cursor.expect_mark("=")?;
        Ok((names, cursor.selector()?))
    }

    /// Claims each name for `what` and points it at `found`.
    fn define(&mut self, cursor: &Cursor, names: &[(usize, String)], what: &'static str, found: &Rc<Ref>) {
        for (at, name) in names {
            match self.defs.claim(name, what, cursor.line()) {
                Ok(()) => Rc::make_mut(&mut self.defs.refs).insert(name.clone(), found.clone()),
                Err(problem) => self.errors.push(cursor.error_at(*at, problem)),
            }
        }
    }

    /// `alias name = selector`.
    fn alias(&mut self, cursor: &mut Cursor<'a>) -> Result<(), Error> {
        cursor.expect("alias")?;
        let (names, selector) = self.named_selector(cursor, "the alias's name, like alias send = button \"Send\"")?;
        cursor.end()?;
        let found = Rc::new(Ref {
            path: names[0].1.clone(),
            kind: NameKind::Alias,
            line: cursor.line(),
            file: self.defs.file.clone(),
            selector,
            fields: Default::default(),
        });
        self.define(cursor, &names, "alias", &found);
        Ok(())
    }

    /// `screen name = selector {`, its fields on the lines after.
    fn screen(&mut self, cursor: &mut Cursor<'a>) -> Result<(), Error> {
        cursor.expect("screen")?;
        let line = cursor.line();
        let (names, selector) = self.named_selector(cursor, "the screen's name, like screen inbox = #inbox {")?;
        let path = names[0].1.clone();
        let fields = if cursor.peek_mark("{") {
            if !self.open(cursor, "the screen's selector") {
                return Ok(());
            }
            self.fields(line, &selector, &path)
        } else {
            cursor.end()?;
            Default::default()
        };
        let found = Rc::new(Ref { path, kind: NameKind::Screen, line, file: self.defs.file.clone(), selector, fields });
        self.define(cursor, &names, "screen", &found);
        Ok(())
    }

    /// A screen's fields, each `name = selector`, found inside `root`; one
    /// with a block has fields of its own.
    fn fields(
        &mut self,
        start: usize,
        root: &crate::select::Selector,
        path: &str,
    ) -> std::collections::BTreeMap<String, Rc<Ref>> {
        let mut fields = std::collections::BTreeMap::new();
        let mut lines: HashMap<String, usize> = HashMap::new();
        self.body(start, "this screen", |reader, mut cursor| {
            let line = cursor.line();
            let read = reader.named_selector(&mut cursor, "a field's name, like compose = button \"Compose\"");
            let (names, own) = match read {
                Ok(read) => read,
                Err(error) => {
                    reader.errors.push(error);
                    if cursor.code().ends_with('{') {
                        reader.skip_block();
                    }
                    return;
                }
            };
            let full = format!("{path}.{}", names[0].1);
            let selector = match own.inside(root) {
                Ok(selector) => selector,
                Err(error) => {
                    reader.errors.push(reader.line_error(line, format!("{full} inside its screen: {}", error.message)));
                    return;
                }
            };
            let inner = if cursor.peek_mark("{") {
                if !reader.open(&mut cursor, "the field's selector") {
                    return;
                }
                reader.fields(line, &selector, &full)
            } else {
                if let Err(error) = cursor.end() {
                    reader.errors.push(error);
                    return;
                }
                Default::default()
            };
            let file = reader.defs.file.clone();
            let found = Rc::new(Ref { path: full, kind: NameKind::Field, line, file, selector, fields: inner });
            for (at, name) in names {
                if let Some(first) = lines.get(&name) {
                    reader
                        .errors
                        .push(cursor.error_at(at, format!("{path} already has a field `{name}`, on line {first}")));
                    continue;
                }
                lines.insert(name.clone(), line);
                fields.insert(name, found.clone());
            }
        });
        fields
    }

    /// `before each {` and the like, and its lines. The `each` ones know the
    /// test they play around as `test`.
    fn hook(&mut self, mut cursor: Cursor<'a>) -> Option<Hook> {
        let line = cursor.line();
        let before = cursor.eat("before");
        if !before {
            cursor.expect("after").ok()?;
        }
        let when = match (before, cursor.peek_word()) {
            (true, Some("all")) => When::BeforeAll,
            (true, Some("each")) => When::BeforeEach,
            (false, Some("each")) => When::AfterEach,
            (false, Some("all")) => When::AfterAll,
            _ => {
                let word = if before { "before" } else { "after" };
                let error = cursor.expected(&format!("all or each after {word}, like {word} each {{"));
                self.errors.push(error);
                self.skip_block();
                return None;
            }
        };
        cursor.eat(if matches!(when, When::BeforeAll | When::AfterAll) { "all" } else { "each" });
        if !self.open(&mut cursor, when.as_str()) {
            self.skip_block();
            return None;
        }
        let mut names = self.kept_names();
        if when.each() {
            names.add("test");
        }
        let what = format!("this {} block", when.as_str());
        let mut ctx = Ctx { names, handler: false, in_fn: false };
        let lines = self.lines(line, &what, &mut ctx);
        if let Err((line, message)) = statement::check_names(&lines) {
            self.errors.push(self.line_error(line, message));
        }
        let lets = match when {
            When::BeforeAll => ctx
                .names
                .all()
                .iter()
                .filter(|name| !self.kept.iter().any(|kept| kept.name == **name))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        Some(Hook { when, line, lines, from: None, global: false, lets })
    }

    /// Takes in the variables a `before all` block leaves, for the lines
    /// read after it.
    fn keep(&mut self, hook: &Hook) {
        let by = match &hook.from {
            Some(from) => {
                let file = std::path::Path::new(&from.file)
                    .file_name()
                    .map_or(from.file.as_str(), |name| name.to_str().unwrap_or(&from.file));
                format!("{file}'s before all block (line {})", hook.line)
            }
            None => format!("the before all block (line {})", hook.line),
        };
        for name in &hook.lets {
            if !self.kept.iter().any(|kept| kept.name == *name) {
                self.kept.push(Kept { name: name.clone(), by: by.clone() });
            }
        }
    }

    /// The before all blocks' variables, which a test or a hook starts with.
    fn kept_names(&self) -> Names {
        let mut names = Names::default();
        for kept in &self.kept {
            names.add(&kept.name);
        }
        names
    }

    /// `fn name(param, param = default) {` and its lines.
    fn function(&mut self, mut cursor: Cursor<'a>) -> Option<Function> {
        let line = cursor.line();
        cursor.expect("fn").ok()?;
        let (_, name, params) = match fn_header(&mut cursor) {
            Ok(header) => header,
            Err(error) => {
                self.errors.push(error);
                self.skip_block();
                return None;
            }
        };
        if !self.open(&mut cursor, "the function's name and parameters") {
            self.skip_block();
            return None;
        }
        let mut names = Names::default();
        for param in &params {
            if let Some((what, at)) = self.defs.claimant(&param.name) {
                self.errors.push(
                    self.line_error(
                        line,
                        format!("parameter `{}` is {what} ({at}); call it something else", param.name),
                    ),
                );
            }
            names.add(&param.name);
        }
        let lines = self.lines(line, "this function", &mut Ctx { names, handler: false, in_fn: true });
        if let Err((line, message)) = statement::check_names(&lines) {
            self.errors.push(self.line_error(line, message));
        }
        Some(Function { name, params, line, lines, from: None })
    }

    /// A body's lines up to its `}`: statements, calls and blocks.
    fn lines(&mut self, start: usize, what: &str, ctx: &mut Ctx) -> Vec<Line> {
        self.lines_until(start, what, ctx, false).0
    }

    /// A body's lines up to its `}`, and with `branches` the `} else` line
    /// that ended it, when one did.
    fn lines_until(
        &mut self,
        start: usize,
        what: &str,
        ctx: &mut Ctx,
        branches: bool,
    ) -> (Vec<Line>, Option<Cursor<'a>>) {
        let mut lines = Vec::new();
        let closer = self.body_until(start, what, branches, |reader, cursor| reader.body_line(cursor, ctx, &mut lines));
        let mut handler = None;
        for line in &lines {
            if matches!(&line.action, Action::Block(Block { flow: Flow::OnError, .. })) {
                match handler {
                    Some(first) => self.errors.push(
                        self.line_error(line.line, format!("{what} already has an on error block, on line {first}")),
                    ),
                    None => handler = Some(line.line),
                }
            }
        }
        (lines, closer)
    }

    fn body_line(&mut self, mut cursor: Cursor<'a>, ctx: &mut Ctx, lines: &mut Vec<Line>) {
        let line = cursor.line();
        // `check accessibility` is a step; a `check {` block goes in a precondition.
        let step = cursor.peek_word() == Some("check") && !cursor.code().ends_with('{');
        if !step && cursor.peek_word().is_some_and(|word| BLOCKS.contains(&word)) {
            lines.extend(self.block(cursor, ctx));
            return;
        }
        if cursor.peek_word() == Some("else") {
            self.errors.push(cursor.error("else goes on the line of its if block's }, like } else {"));
            if cursor.code().ends_with('{') {
                self.skip_block();
            }
            return;
        }
        if cursor.code().ends_with('{') {
            self.errors.push(
                cursor.error("only if, for, retry, timeout, on error, precondition and in window open a block here"),
            );
            self.skip_block();
            return;
        }
        let code = cursor.code().to_owned();
        let Some(holes) = self.holes.take(line, &|name| ctx.names.has(name)) else {
            return;
        };
        // A `shell` command's or an `http` request's own `timeout 2m` is its
        // option, not the line's.
        let timeout = match if has_shell(&code) { Ok(None) } else { cursor.timeout_suffix() } {
            Ok(timeout) => timeout,
            Err(error) => {
                self.errors.push(error);
                return;
            }
        };
        let actions = match self.statement(&mut cursor, ctx) {
            Ok(actions) => actions,
            Err(error) => {
                self.errors.push(error);
                return;
            }
        };
        let read = fill::wrap(actions, &holes).into_iter().map(|action| Line { action, line });
        match timeout {
            None => lines.extend(read),
            Some((_, ms)) => lines.push(Line {
                // Its line plays filled; what it says is as written.
                action: Action::Block(Block {
                    flow: Flow::Timeout(ms),
                    code: holes.iter().fold(code, |code, hole| code.replace(&hole.token, &hole.written())),
                    lines: read.collect(),
                }),
                line,
            }),
        }
    }

    /// A line's actions: a call, or a statement.
    fn statement(&mut self, cursor: &mut Cursor<'a>, ctx: &mut Ctx) -> Result<Vec<Action>, Error> {
        let at = cursor.here();
        if let Some(word) = cursor.peek_word() {
            cursor.eat(word);
            if word == "let" {
                let name_at = cursor.here();
                if let Some((what, line)) = cursor.peek_word().and_then(|name| self.defs.claimant(name)) {
                    let name = cursor.peek_word().unwrap_or_default();
                    return Err(cursor
                        .error_at(name_at, format!("`{name}` is {what} ({line}); call the variable something else")));
                }
                if let Some(problem) = cursor.peek_word().and_then(|name| shadows(&self.kept, ctx, name)) {
                    return Err(cursor.error_at(name_at, problem));
                }
                if let Some(actions) = self.let_call(cursor, ctx)? {
                    return Ok(actions);
                }
            } else if word == "return" {
                return self.return_line(cursor, ctx);
            } else if cursor.next_is("(") && !defs::TAKEN.contains(&word) {
                let mut actions = Vec::new();
                let call = self.call(cursor, word, at, &ctx.names, &mut actions)?;
                cursor.end()?;
                actions.push(Action::Call(call));
                return Ok(actions);
            }
            cursor.rewind(at);
        }
        statement::statement(cursor, &mut ctx.names).map_err(|error| self.misplaced_call(cursor, at, error))
    }

    /// `error`, unless the line has a call to a function in it: a call's
    /// result can't go where only a value can.
    fn misplaced_call(&self, cursor: &Cursor<'a>, at: usize, error: Error) -> Error {
        let code = cursor.code();
        let call = self.defs.functions.keys().find(|name| {
            code.match_indices(name.as_str()).any(|(start, _)| {
                code[start + name.len()..].starts_with('(')
                    && !code[..start].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '-')
            })
        });
        match call {
            Some(name) => cursor.error_at(at, format!("{name}(...) can't go here: a function's result can only be taken by a let, a call's argument or a return")),
            None => error,
        }
    }

    /// `name = f(value, ...)`, after `let`: the call, with the variable its
    /// result goes in. None when the value isn't a call.
    fn let_call(&mut self, cursor: &mut Cursor<'a>, ctx: &mut Ctx) -> Result<Option<Vec<Action>>, Error> {
        let start = cursor.here();
        let Some(name) = cursor.peek_word().map(str::to_owned) else {
            return Ok(None);
        };
        cursor.eat(&name);
        let named = cursor.eat_mark("=");
        let at = cursor.here();
        let function = cursor.peek_word().filter(|_| named);
        let Some(function) = function.filter(|word| !defs::TAKEN.contains(word)) else {
            cursor.rewind(start);
            return Ok(None);
        };
        cursor.eat(function);
        if !cursor.next_is("(") {
            cursor.rewind(start);
            return Ok(None);
        }
        if values::reserved(&name) {
            return Err(
                cursor.error_at(start, format!("{name} is the language's own; call the variable something else"))
            );
        }
        let mut actions = Vec::new();
        let result = self.call(cursor, function, at, &ctx.names, &mut actions).and_then(|call| {
            Self::end_of_call(cursor)?;
            Ok(call)
        });
        // Known from here even when the call has a problem, as a `let`'s is.
        ctx.names.add(&name);
        let mut call = result?;
        self.takes_value(cursor, function, at);
        call.bind = Some(name);
        actions.push(Action::Call(call));
        Ok(Some(actions))
    }

    /// `return`, `return value` or `return f(value, ...)`, after `return`.
    fn return_line(&mut self, cursor: &mut Cursor<'a>, ctx: &mut Ctx) -> Result<Vec<Action>, Error> {
        let at = cursor.here();
        if !ctx.in_fn {
            return Err(cursor.error_at(at, "return goes in a fn: it ends the function, giving its value".to_owned()));
        }
        let code = cursor.code().to_owned();
        if cursor.at_end() {
            return Ok(vec![Action::Return(Return { value: None, code })]);
        }
        let mut actions = Vec::new();
        let value = match self.call_here(cursor, &ctx.names, &mut actions)? {
            Some(temp) => Expr::Var(temp),
            None => values::value(cursor, &ctx.names)?,
        };
        Self::end_of_call(cursor)?;
        actions.push(Action::Return(Return { value: Some(value), code }));
        Ok(actions)
    }

    /// A call where one can give its value: it's put in `actions`, and the
    /// hidden variable its result goes in is given. None when what comes
    /// next isn't a call.
    fn call_here(
        &mut self,
        cursor: &mut Cursor<'a>,
        names: &Names,
        actions: &mut Vec<Action>,
    ) -> Result<Option<String>, Error> {
        let at = cursor.here();
        let Some(word) = cursor.peek_word().filter(|word| !defs::TAKEN.contains(word)) else {
            return Ok(None);
        };
        cursor.eat(word);
        if !cursor.next_is("(") {
            cursor.rewind(at);
            return Ok(None);
        }
        let mut call = self.call(cursor, word, at, names, actions)?;
        self.takes_value(cursor, word, at);
        self.temps += 1;
        let temp = format!("$call{}", self.temps);
        call.bind = Some(temp.clone());
        actions.push(Action::Call(call));
        Ok(Some(temp))
    }

    /// The end of a line a call's value is taken on: no math after it.
    fn end_of_call(cursor: &mut Cursor<'a>) -> Result<(), Error> {
        if cursor.at_end() {
            return Ok(());
        }
        Err(cursor.error("a function's result can't go in math, a stage or a check: take it with let first"))
    }

    /// Notes that `name`, called at `at`, must return a value: said at the
    /// end of the file, when every function's lines are known.
    fn takes_value(&mut self, cursor: &Cursor<'a>, name: &str, at: usize) {
        let error = cursor.error_at(at, format!("{name} returns nothing, so there's no value to take from it"));
        self.valued.push((name.to_owned(), error));
    }

    /// `name(value, ...)`, after the name, up to its `)`. A call in an
    /// argument goes in `before`, its result a hidden variable.
    fn call(
        &mut self,
        cursor: &mut Cursor<'a>,
        name: &str,
        at: usize,
        names: &Names,
        before: &mut Vec<Action>,
    ) -> Result<Call, Error> {
        let Some(sig) = self.defs.functions.get(name) else {
            let mut known: Vec<&str> = self.defs.functions.keys().map(String::as_str).collect();
            known.sort_unstable();
            let known = if known.is_empty() { "none".to_owned() } else { known.join(", ") };
            return Err(cursor.error_at(at, format!("`{name}` isn't a function (there are: {known})")));
        };
        let sig = sig.clone();
        cursor.expect_mark("(")?;
        let mut args = Vec::new();
        if !cursor.eat_mark(")") {
            loop {
                match self.call_here(cursor, names, before)? {
                    Some(temp) => {
                        if !cursor.peek_mark(",") && !cursor.peek_mark(")") {
                            return Err(cursor.error(
                                "a function's result can't go in math, a stage or a check: take it with let first",
                            ));
                        }
                        args.push(Expr::Var(temp));
                    }
                    None => args.push(values::value(cursor, names)?),
                }
                if cursor.eat_mark(")") {
                    break;
                }
                cursor.expect_mark(",")?;
            }
        }
        sig.check(name, args.len()).map_err(|problem| cursor.error_at(at, problem))?;
        Ok(Call { name: name.to_owned(), args, code: cursor.code().to_owned(), bind: None })
    }

    /// A block: its first line, then its lines up to its `}`.
    fn block(&mut self, mut cursor: Cursor<'a>, ctx: &mut Ctx) -> Option<Line> {
        let line = cursor.line();
        let code = cursor.code().trim_end_matches('{').trim_end().to_owned();
        // Its values are the lines' before it: a `for`'s own name isn't one
        // yet. A problem with one is told, and its lines are still read.
        let holes = self.holes.take(line, &|name| ctx.names.has(name)).unwrap_or_default();
        let opens = cursor.cut_brace();
        let flow = block_header(&mut cursor, ctx, &self.defs, &self.kept).and_then(|flow| {
            if opens {
                cursor.end()?;
            }
            Ok(flow)
        });
        let flow = match flow {
            Ok(flow) => flow,
            Err(error) => {
                self.errors.push(error);
                if opens {
                    self.skip_block();
                }
                return None;
            }
        };
        if !opens {
            self.open(&mut cursor, "the block's first line");
            return None;
        }
        let lines = match flow {
            Flow::Branch(_) => return Some(self.if_chain(line, code, flow, holes, ctx)),
            Flow::Precondition => self.precondition(line, ctx),
            Flow::OnError => {
                let was = std::mem::replace(&mut ctx.handler, true);
                let lines = self.lines(line, "this on error block", ctx);
                ctx.handler = was;
                lines
            }
            Flow::Window(_) => self.lines(line, "this in window block", ctx),
            _ => {
                let what = format!("this {} block", code.split_whitespace().next().unwrap_or_default());
                self.lines(line, &what, ctx)
            }
        };
        let block = Action::Block(Block { flow, code, lines });
        Some(Line { action: fill::wrap(vec![block], &holes).remove(0), line })
    }

    /// An `if` block, its first line read (`flow`, its first branch), and
    /// the `} else if` and `} else` blocks after it. A `let` in a branch is
    /// known only in that branch, as it may not play. Each branch's values
    /// (`holes`, the first's) fill as it's asked.
    fn if_chain(&mut self, start: usize, code: String, first: Flow, holes: Vec<fill::Hole>, ctx: &mut Ctx) -> Line {
        let mut branches = Vec::new();
        let (mut flow, mut branch_code, mut at, mut holes) = (first, code.clone(), start, holes);
        loop {
            let what = if at == start { "this if block".to_owned() } else { format!("the {branch_code} block") };
            let mut inner = Ctx { names: ctx.names.clone(), handler: ctx.handler, in_fn: ctx.in_fn };
            let (lines, closer) = self.lines_until(at, &what, &mut inner, true);
            let last = flow == Flow::Branch(None);
            let branch = Action::Block(Block { flow, code: branch_code, lines });
            branches.push(Line { action: fill::wrap(vec![branch], &holes).remove(0), line: at });
            let Some(mut closer) = closer else {
                break;
            };
            holes = self.holes.take(closer.line(), &|name| ctx.names.has(name)).unwrap_or_default();
            let opens = closer.code().ends_with('{');
            match self.else_header(&mut closer, ctx, last) {
                Ok(next) => {
                    at = closer.line();
                    branch_code = closer.code().trim_start_matches('}').trim_start().to_owned();
                    flow = next;
                }
                Err(error) => {
                    self.errors.push(error);
                    if opens {
                        self.skip_block();
                    }
                    break;
                }
            }
        }
        Line { action: Action::Block(Block { flow: Flow::If, code, lines: branches }), line: start }
    }

    /// `} else {` or `} else if <condition> {`, read up to its `{`: the
    /// branch it opens. `after_else` says the branch before was an `else`.
    fn else_header(&self, cursor: &mut Cursor<'a>, ctx: &Ctx, after_else: bool) -> Result<Flow, Error> {
        cursor.expect_mark("}")?;
        let at = cursor.here();
        cursor.expect("else")?;
        if after_else {
            return Err(cursor.error_at(at, "an if block's else is its last branch: else if goes before it"));
        }
        if !cursor.cut_brace() {
            return Err(cursor.expected("{ at the end of the line, the branch's lines on the lines after"));
        }
        let flow = if cursor.eat("if") {
            Flow::Branch(Some(statement::guard(cursor, &ctx.names)?))
        } else {
            cursor.end().map_err(|_| cursor.expected("{, or if and a condition, after else"))?;
            Flow::Branch(None)
        };
        Ok(flow)
    }

    /// A precondition's lines: its `check {` block, then its `setup {`.
    fn precondition(&mut self, start: usize, ctx: &mut Ctx) -> Vec<Line> {
        const SAYS: &str = "a precondition holds a check { block, then a setup { block";
        let mut lines = Vec::new();
        let mut wrong = false;
        self.body(start, "this precondition", |reader, mut cursor| {
            let line = cursor.line();
            let kind = cursor.peek_word().filter(|word| matches!(*word, "check" | "setup"));
            let Some(kind) = kind else {
                wrong = true;
                reader.errors.push(cursor.error(SAYS));
                if cursor.code().ends_with('{') {
                    reader.skip_block();
                }
                return;
            };
            cursor.eat(kind);
            if !reader.open(&mut cursor, &format!("`{kind}`")) {
                return;
            }
            let flow = if kind == "check" { Flow::Check } else { Flow::Setup };
            let inner = reader.lines(line, &format!("this {kind} block"), ctx);
            lines.push(Line { action: Action::Block(Block { flow, code: kind.to_owned(), lines: inner }), line });
        });
        let flows: Vec<&Flow> = lines
            .iter()
            .filter_map(|line| match &line.action {
                Action::Block(block) => Some(&block.flow),
                _ => None,
            })
            .collect();
        if !wrong && flows != [&Flow::Check, &Flow::Setup] {
            self.errors.push(self.line_error(start, format!("{SAYS}, one of each")));
        }
        lines
    }

    /// The test's name, its tags and its needs.
    fn test_header(&mut self, cursor: &mut Cursor) -> Option<(String, Vec<String>, Vec<String>)> {
        let at = cursor.here();
        let name = match cursor.string("the test's name in quotes, like test \"sends a reply\" {") {
            Ok(name) => name,
            Err(error) => {
                self.errors.push(error);
                return None;
            }
        };
        if let Err(problem) = check_test_name(&name) {
            self.errors.push(cursor.error_at(at, problem));
            return None;
        }
        let mut tags = Vec::new();
        while cursor.eat_mark("@") {
            match cursor.tag() {
                Some(tag) => tags.push(tag.to_owned()),
                None => {
                    self.errors.push(cursor.error("a tag is letters, digits, - and _ straight after @, like @smoke"));
                    return None;
                }
            }
        }
        let mut needs: Vec<String> = Vec::new();
        if cursor.eat("needs") {
            loop {
                cursor.skip_space();
                match cursor.tag() {
                    Some(need) if !needs.iter().any(|had| had == need) => needs.push(need.to_owned()),
                    Some(need) => {
                        self.errors.push(cursor.error(format!("the test needs {need} twice")));
                        return None;
                    }
                    None => {
                        self.errors.push(cursor.error(
                            "a need is letters, digits, - and _, the needs split by commas, like needs fresh-install, camera-unasked",
                        ));
                        return None;
                    }
                }
                if !cursor.eat_mark(",") {
                    break;
                }
            }
            if cursor.peek_mark("@") {
                self.errors.push(cursor.error("a test's tags go before its needs"));
                return None;
            }
        }
        Some((name, tags, needs))
    }

    fn app(&mut self, mut cursor: Cursor<'a>) -> Option<App> {
        let line = cursor.line();
        cursor.expect("app").ok()?;
        let name = cursor.peek_word().map(str::to_owned);
        if name.is_some() {
            cursor.word("a name").ok()?;
        }
        if !self.open(&mut cursor, "the app's name") {
            self.skip_block();
            return None;
        }
        let mut app = App { name, line, ..App::default() };
        self.body(line, "the app block", |reader, mut cursor| {
            let had_both = app.look.get(Key::Time).is_some() && app.look.get(Key::Zone).is_some();
            let at = cursor.here();
            let checked = app_line(&mut app, &mut cursor)
                // Told on the line that makes the pair.
                .and_then(|()| match app.look.check() {
                    Err(problem) if !had_both => Err(cursor.error_at(at, problem)),
                    _ => Ok(()),
                });
            if let Err(error) = checked {
                reader.errors.push(error);
            }
        });
        Some(app)
    }
}

/// Whether a line is `} else ...`: an if block's branch closing and the
/// next opening.
fn else_line(code: &str) -> bool {
    code.strip_prefix('}').is_some_and(|rest| {
        let rest = rest.trim_start();
        rest.strip_prefix("else").is_some_and(|after| !after.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    })
}

/// Whether a line is `before all`'s, the cursor left where it was.
fn before_all(cursor: &mut Cursor) -> bool {
    let at = cursor.here();
    let found = cursor.eat("before") && cursor.peek_word() == Some("all");
    cursor.rewind(at);
    found
}

/// The problem with a test or a hook giving `name` a value when a before
/// all block sets it: they read it as it is. A function's variables are
/// its own.
fn shadows(kept: &[Kept], ctx: &Ctx, name: &str) -> Option<String> {
    let kept = kept.iter().find(|kept| kept.name == name).filter(|_| !ctx.in_fn)?;
    Some(format!("`{name}` is set in {}, and the tests only read it; call the variable something else", kept.by))
}

/// Whether a line starts a block that goes at the top of a file.
fn starts_block(code: &str) -> bool {
    matches!(code.split_whitespace().next(), Some("test" | "app" | "fn" | "screen" | "before" | "after"))
        && code.ends_with('{')
}

/// `name(param, param = default)`, after `fn`: where the name is, the name
/// and the parameters.
fn fn_header(cursor: &mut Cursor) -> Result<(usize, String, Vec<Param>), Error> {
    let at = cursor.here();
    let name = cursor.word("the function's name, like fn open_folder(name) {")?.to_owned();
    if !cursor.next_is("(") {
        return Err(cursor.expected("`(` straight after the function's name, then its parameters"));
    }
    cursor.expect_mark("(")?;
    let mut params: Vec<Param> = Vec::new();
    let mut names = Names::default();
    if !cursor.eat_mark(")") {
        loop {
            let param_at = cursor.here();
            let param = cursor.word("a parameter's name")?.to_owned();
            if values::reserved(&param) {
                return Err(cursor
                    .error_at(param_at, format!("{param} is the language's own; call the parameter something else")));
            }
            if names.has(&param) {
                return Err(cursor.error_at(param_at, format!("{name} already has a parameter `{param}`")));
            }
            let default = if cursor.eat_mark("=") {
                Some(values::value(cursor, &names)?)
            } else if params.iter().any(|param| param.default.is_some()) {
                return Err(cursor.error_at(param_at, "a parameter without a default can't come after one with one"));
            } else {
                None
            };
            names.add(&param);
            params.push(Param { name: param, default });
            if cursor.eat_mark(")") {
                break;
            }
            cursor.expect_mark(",")?;
        }
    }
    Ok((at, name, params))
}

/// A block's first line, up to its `{`.
fn block_header(cursor: &mut Cursor, ctx: &mut Ctx, defs: &Defs, kept: &[Kept]) -> Result<Flow, Error> {
    let at = cursor.here();
    let word = cursor.word("a block")?;
    Ok(match word {
        "for" => {
            let (var, over) = for_header(cursor, ctx, defs, kept)?;
            Flow::For { var, over }
        }
        "retry" => {
            let count_at = cursor.here();
            let count = cursor.count("how many more times to try, like retry 3 times {")?;
            if count == 0 {
                return Err(cursor.error_at(count_at, "retry 1 time or more"));
            }
            if !(cursor.eat("times") || cursor.eat("time")) {
                return Err(cursor.expected("`times`"));
            }
            Flow::Retry(u32::try_from(count).map_err(|_| cursor.error_at(count_at, "that's too many retries"))?)
        }
        "timeout" => Flow::Timeout(cursor.duration("how long the block may take, like timeout 5s {")?),
        "on" => {
            cursor.expect("error")?;
            if ctx.handler {
                return Err(cursor.error_at(at, "an on error block can't go in another"));
            }
            Flow::OnError
        }
        "precondition" => Flow::Precondition,
        "if" => Flow::Branch(Some(statement::guard(cursor, &ctx.names)?)),
        "in" => {
            cursor.expect("window")?;
            let name_at = cursor.here();
            let name = cursor.string("the window's title in quotes, like in window \"Accounts\" {")?;
            if name.trim().is_empty() {
                return Err(cursor.error_at(name_at, "say which window by its title, like in window \"Accounts\" {"));
            }
            Flow::Window(name)
        }
        _ => return Err(cursor.error_at(at, format!("a {word} block goes in a precondition block"))),
    })
}

/// `name in <value>`, after `for`: the variable, put in `ctx`, and what it
/// goes over.
fn for_header(cursor: &mut Cursor, ctx: &mut Ctx, defs: &Defs, kept: &[Kept]) -> Result<(String, Over), Error> {
    let var_at = cursor.here();
    let var = cursor.word("the loop's variable, like for name in [\"a\", \"b\"] {")?.to_owned();
    if values::reserved(&var) {
        return Err(cursor.error_at(var_at, format!("{var} is the language's own; call the variable something else")));
    }
    if let Some((what, line)) = defs.claimant(&var) {
        return Err(cursor.error_at(var_at, format!("`{var}` is {what} ({line}); call the variable something else")));
    }
    if let Some(problem) = shadows(kept, ctx, &var) {
        return Err(cursor.error_at(var_at, problem));
    }
    cursor.expect("in")?;
    let over = if cursor.peek_mark("[") || values::starts_value(cursor, &ctx.names) {
        let first = values::value(cursor, &ctx.names)?;
        if cursor.eat_mark("..") { Over::Range(first, values::value(cursor, &ctx.names)?) } else { Over::Value(first) }
    } else {
        Over::Value(Expr::Find { node: cursor.target()?, fields: None })
    };
    ctx.names.add(&var);
    Ok((var, over))
}

/// A test's name names its folder in the run: no `/`, and not hidden.
fn check_test_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("a test's name can't be empty".into());
    }
    if name.starts_with('.') || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return Err(format!(
            "{name:?} can't name a test: it names the test's folder, so no /, \\ or line breaks, and no . first"
        ));
    }
    Ok(())
}

/// One line of the app block.
fn app_line(app: &mut App, cursor: &mut Cursor) -> Result<(), Error> {
    let at = cursor.here();
    let key = cursor.word("run, size, port, shown, reuse, env or a time and look setting")?;
    let twice = |cursor: &Cursor, set: bool| {
        if set { Err(cursor.error_at(at, format!("the app block says {key} twice"))) } else { Ok(()) }
    };
    match key {
        "run" => {
            twice(cursor, app.run.is_some())?;
            let program = cursor.string("the app's path in quotes, like run \"target/debug/app\"")?;
            let mut args = Vec::new();
            while !cursor.at_end() {
                args.push(cursor.string("an argument in quotes")?);
            }
            app.run = Some((program, args));
        }
        "size" => {
            twice(cursor, app.size.is_some())?;
            let (at, size) = cursor.chunk("the window's size, like 800x500")?;
            app.size = Some(Size::parse(size).map_err(|problem| cursor.error_at(at, problem))?);
        }
        "port" => {
            twice(cursor, app.port.is_some())?;
            let here = cursor.here();
            let port = cursor.count("the port")?;
            app.port = Some(
                u16::try_from(port)
                    .ok()
                    .filter(|port| *port > 0)
                    .ok_or_else(|| cursor.error_at(here, format!("port {port} should be 1 to 65535")))?,
            );
        }
        "shown" | "reuse" => {
            let value = if cursor.at_end() || cursor.eat("true") {
                true
            } else if cursor.eat("false") {
                false
            } else {
                return Err(cursor.expected("true, false or the end of the line"));
            };
            let slot = if key == "shown" { &mut app.shown } else { &mut app.reuse };
            twice(cursor, slot.is_some())?;
            *slot = Some(value);
        }
        "env" => {
            let name = cursor.word("the variable's name, like env API_URL \"http://localhost\"")?.to_owned();
            if app.env.iter().any(|(set, _)| *set == name) {
                return Err(cursor.error_at(at, format!("the app block sets env {name} twice")));
            }
            let value = cursor.string("the variable's value in quotes")?;
            app.env.push((name, value));
        }
        _ => {
            let Some(setting) = Key::ALL.into_iter().find(|setting| setting.name() == key) else {
                let settings = Key::ALL.map(Key::name).join(", ");
                return Err(cursor.error_at(
                    at,
                    format!("the app block takes run, size, port, shown, reuse, env, {settings}, not {key}"),
                ));
            };
            twice(cursor, app.look.get(setting).is_some())?;
            let (at, value) = cursor.chunk(&format!("the {key}, without quotes"))?;
            app.look.set(setting, value).map_err(|problem| cursor.error_at(at, problem))?;
        }
    }
    cursor.end()
}

#[cfg(test)]
mod fill_tests;
#[cfg(test)]
mod flow_tests;
#[cfg(test)]
mod hook_tests;
#[cfg(test)]
mod if_tests;
#[cfg(test)]
mod import_tests;
#[cfg(test)]
mod rows_tests;
#[cfg(test)]
mod tests;

/// Whether a line holds a `shell json|csv|text|result` value or an `http
/// get|post|put|patch|delete` request.
fn has_shell(code: &str) -> bool {
    let words: Vec<&str> = code.split_whitespace().collect();
    words.windows(2).any(|pair| {
        (pair[0] == "shell" && matches!(pair[1], "json" | "csv" | "text" | "result"))
            || (pair[0] == "http" && matches!(pair[1], "get" | "post" | "put" | "patch" | "delete"))
    })
}
