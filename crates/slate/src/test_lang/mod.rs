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
//! Selectors are [`crate::select`]'s, written straight into the line. A
//! problem names its line and column, and every problem in the file is
//! found at once: a file with any is not run.

mod condition;
mod cursor;
mod statement;
pub mod values;

use std::fmt;

use crate::protocol::Size;
use crate::steps::Step;

use cursor::Cursor;

/// A `.slate` file, read.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub app: Option<App>,
    pub tests: Vec<Test>,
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
}

/// A `test "name" @tag {` block.
#[derive(Clone, Debug, PartialEq)]
pub struct Test {
    pub name: String,
    pub tags: Vec<String>,
    /// The line `test` is on.
    pub line: usize,
    pub lines: Vec<Line>,
}

/// What one line of a test does, and the line.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub action: Action,
    pub line: usize,
}

/// A step for the app, or a recording the runner starts or stops.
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
    /// A line with values in it: `let`, or an `expect`, `wait for`, `type`
    /// or `set` on one. The runner works it out as the test plays.
    Value(values::Eval),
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

/// Reads a `.slate` file's text, giving every problem in it.
pub fn parse(text: &str) -> Result<File, Vec<Error>> {
    let mut reader = Reader { text, lines: text.lines().enumerate().peekable(), errors: Vec::new() };
    let mut file = File { app: None, tests: Vec::new() };
    while let Some(mut cursor) = reader.next_line() {
        match cursor.peek_word() {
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
                    cursor.expected("a test (test \"name\" {) or the app block (app {)")
                };
                reader.errors.push(error);
            }
        }
    }
    if reader.errors.is_empty() {
        Ok(file)
    } else {
        reader.errors.sort_by_key(|error| (error.line, error.column));
        Err(reader.errors)
    }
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
}

impl<'a> Reader<'a> {
    /// A problem with a whole line, pointing where its code starts.
    fn line_error(&self, line: usize, message: String) -> Error {
        let source = self.text.lines().nth(line - 1).unwrap_or_default();
        let column = source[..source.len() - source.trim_start().len()].chars().count() + 1;
        Error { line, column, message, source: source.to_owned() }
    }

    /// The next line with code on it.
    fn next_line(&mut self) -> Option<Cursor<'a>> {
        for (index, line) in self.lines.by_ref() {
            let mut cursor = Cursor::new(index + 1, line);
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
    fn body(&mut self, start: usize, what: &str, mut line: impl FnMut(&mut Self, Cursor<'a>)) {
        loop {
            let Some(cursor) = self.next_line() else {
                self.errors.push(self.line_error(start, format!("{what} has no closing }}")));
                return;
            };
            if cursor.code() == "}" {
                return;
            }
            // A block that never closes would take every block after it.
            if starts_block(cursor.code()) {
                let mut cursor = cursor;
                self.errors.push(cursor.error(format!("{what} (line {start}) has no closing }} before this")));
                return;
            }
            line(self, cursor);
        }
    }

    /// Skips the lines of a block whose first line didn't read: up to its
    /// `}`, or to the next block.
    fn skip_block(&mut self) {
        while let Some((_, line)) = self.lines.peek() {
            let code = line[..cursor::code_end(line)].trim();
            if starts_block(code) {
                return;
            }
            self.lines.next();
            if code == "}" {
                return;
            }
        }
    }

    fn test(&mut self, mut cursor: Cursor<'a>) -> Option<Test> {
        let line = cursor.line();
        cursor.expect("test").ok()?;
        let header = self.test_header(&mut cursor);
        let opened = header.is_some() && self.open(&mut cursor, "a test's name and tags");
        let (name, tags) = match header {
            Some(header) if opened => header,
            _ => {
                self.skip_block();
                return None;
            }
        };
        let mut lines = Vec::new();
        let mut names = values::Names::default();
        self.body(line, "this test", |reader, mut cursor| match statement::statement(&mut cursor, &mut names) {
            Ok(actions) => lines.extend(actions.into_iter().map(|action| Line { action, line: cursor.line() })),
            Err(error) => reader.errors.push(error),
        });
        if let Err((line, message)) = statement::check_names(&lines) {
            self.errors.push(self.line_error(line, message));
        }
        Some(Test { name, tags, line, lines })
    }

    fn test_header(&mut self, cursor: &mut Cursor) -> Option<(String, Vec<String>)> {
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
        Some((name, tags))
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
            if let Err(error) = app_line(&mut app, &mut cursor) {
                reader.errors.push(error);
            }
        });
        Some(app)
    }
}

/// Whether a line starts a test or the app block.
fn starts_block(code: &str) -> bool {
    matches!(code.split_whitespace().next(), Some("test" | "app")) && code.ends_with('{')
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
    let key = cursor.word("run, size, port, shown, reuse or env")?;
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
            return Err(
                cursor.error_at(at, format!("the app block takes run, size, port, shown, reuse and env, not {key}"))
            );
        }
    }
    cursor.end()
}

#[cfg(test)]
mod tests;
