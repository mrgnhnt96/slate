//! Works out a test's value lines (see [`slate::test_lang::values`]) as the
//! test plays: its variables, what they read from the app's tree, the data
//! a command gives, an HTTP API's replies and the random picks a run's seed
//! makes.

use std::collections::HashMap;
use std::io::Read as _;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use slate::check;
use slate::test_lang::values::{Compare, Cond, Expr, Fake, Format, Op, Read, Stage, Statement, Test};
use slate::tree::{NODE_STATES, Node, Target, Tree};
use ureq::tls::Certificate;

use crate::config::Vars;
use crate::report::{Kind, Problem};

mod clock;
mod http;
#[cfg(test)]
mod http_tests;
mod invent;

/// How long a `shell` command may run.
pub const SHELL_TIMEOUT: Duration = Duration::from_secs(30);
/// How much a `shell` command may print.
pub const SHELL_OUTPUT: usize = 1 << 20;
/// How much of a failed command's stderr a problem shows.
const SHELL_ERRORS: usize = 2000;
/// How often `wait for` on a value looks again.
const POLL: Duration = Duration::from_millis(250);
/// How much of a value a report shows.
const SHOWN: usize = 200;
/// How much of a value `log` puts in the report.
const LOGGED: usize = 4000;
/// How much of a file `file` reads.
pub const FILE_MOST: u64 = 1 << 20;

/// A value as a test holds it.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Number(f64),
    Bool(bool),
    List(Vec<Value>),
    /// Its fields in the order they were written.
    Record(Vec<(String, Value)>),
    /// A node as the tree had it, without its children.
    Node(Box<Node>),
    /// No value: JSON's `null`, or what `null` writes.
    Null,
    /// A date-time: milliseconds since 1970-01-01 UTC.
    Time(i64),
    /// A span of time, in milliseconds.
    Span(i64),
}

impl Value {
    fn kind(&self) -> &'static str {
        match self {
            Value::Text(_) => "text",
            Value::Number(_) => "a number",
            Value::Bool(_) => "true or false",
            Value::List(_) => "a list",
            Value::Record(_) => "a record",
            Value::Node(_) => "a node",
            Value::Null => "null",
            Value::Time(_) => "a date-time",
            Value::Span(_) => "a span of time",
        }
    }

    /// How a report shows it: text in quotes, a list in brackets.
    pub fn show(&self) -> String {
        self.show_to(SHOWN)
    }

    /// As `show`, in at most `most` characters.
    fn show_to(&self, most: usize) -> String {
        let shown = self.shown();
        if shown.chars().count() <= most {
            return shown;
        }
        format!("{}…", shown.chars().take(most).collect::<String>())
    }

    fn shown(&self) -> String {
        match self {
            Value::Text(text) => format!("{text:?}"),
            Value::Number(number) => number_text(*number),
            Value::Bool(value) => value.to_string(),
            Value::List(items) => format!("[{}]", items.iter().map(Value::shown).collect::<Vec<_>>().join(", ")),
            Value::Record(fields) => format!(
                "{{{}}}",
                fields.iter().map(|(name, value)| format!("{name}: {}", value.shown())).collect::<Vec<_>>().join(", ")
            ),
            Value::Node(node) => node.describe(),
            Value::Null => "null".to_owned(),
            Value::Time(ms) => clock::iso(*ms),
            Value::Span(ms) => clock::span(*ms),
        }
    }

    /// As JSON, for what writes a value out (a file, a request, a command's
    /// input): text, numbers, true and false, lists and records as they
    /// are, `null` as `null`, a node as its text. A number that isn't one
    /// (a division's NaN) is `null`.
    #[allow(dead_code)] // for the steps that save, send and pass values on
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value as Json;
        match self {
            Value::Text(text) => Json::String(text.clone()),
            Value::Number(number) if number.fract() == 0. && number.abs() < 1e15 => Json::from(*number as i64),
            Value::Number(number) => serde_json::Number::from_f64(*number).map_or(Json::Null, Json::Number),
            Value::Bool(value) => Json::Bool(*value),
            Value::List(items) => Json::Array(items.iter().map(Value::to_json).collect()),
            Value::Record(fields) => {
                Json::Object(fields.iter().map(|(name, value)| (name.clone(), value.to_json())).collect())
            }
            Value::Node(node) => Json::String(check::text(node).to_owned()),
            Value::Null => Json::Null,
            Value::Time(_) | Value::Span(_) => Json::String(self.shown()),
        }
    }

    /// As a command's environment variable or stdin: lists and records as
    /// JSON, anything else as text.
    fn as_argument(&self) -> String {
        match self {
            Value::List(_) | Value::Record(_) => self.to_json().to_string(),
            other => other.text().unwrap_or_default(),
        }
    }

    /// As text, the way `type` types it and `+` joins it.
    pub fn text(&self) -> Result<String, Problem> {
        match self {
            Value::Text(text) => Ok(text.clone()),
            Value::Number(number) => Ok(number_text(*number)),
            Value::Bool(value) => Ok(value.to_string()),
            Value::Node(node) => Ok(check::text(node).to_owned()),
            Value::Null => Ok(String::new()),
            Value::Time(ms) => Ok(clock::iso(*ms)),
            Value::Span(ms) => Ok(clock::span(*ms)),
            other => Err(wrong(format!("{} isn't text: {}", other.kind(), other.show()))),
        }
    }

    /// As a number: a number, or text (a node's too) that reads as one.
    fn number(&self) -> Option<f64> {
        match self {
            Value::Number(number) => Some(*number),
            Value::Text(text) => check::number(text),
            Value::Node(node) => check::number(check::text(node)),
            _ => None,
        }
    }

    fn list(&self, stage: &str) -> Result<&[Value], Problem> {
        match self {
            Value::List(items) => Ok(items),
            other => Err(wrong(format!("{stage} takes a list, not {}: {}", other.kind(), other.show()))),
        }
    }
}

/// What a value is written as in a file the way its name says: `.json`, a
/// `.csv` of a list of records, or `.txt`.
fn save_contents(value: &Value, name: &str) -> Result<String, Problem> {
    if name.ends_with(".json") {
        let json = serde_json::to_string_pretty(&value.to_json()).map_err(|error| wrong(error.to_string()))?;
        return Ok(json + "\n");
    }
    if name.ends_with(".csv") {
        return csv_of(value, name);
    }
    let lines = match value {
        Value::List(items) if items.iter().all(|item| item.text().is_ok()) => {
            items.iter().map(Value::text).collect::<Result<Vec<_>, _>>()?
        }
        other => vec![other.text().map_err(|_| {
            wrong(format!("save to {name} takes text, a number or a list of them, not {}: use .json", other.kind()))
        })?],
    };
    Ok(lines.join("\n") + "\n")
}

/// A list of records as CSV: the first row the field names, in the order
/// they first show.
fn csv_of(value: &Value, name: &str) -> Result<String, Problem> {
    let wrong_kind = || wrong(format!("save to {name} takes a list of records, not {}: use .json", value.kind()));
    let Value::List(rows) = value else { return Err(wrong_kind()) };
    let mut header: Vec<&str> = Vec::new();
    for row in rows {
        let Value::Record(fields) = row else { return Err(wrong_kind()) };
        for (field, _) in fields {
            if !header.contains(&field.as_str()) {
                header.push(field);
            }
        }
    }
    let cell = |text: &str| {
        if text.contains([',', '"', '\n', '\r']) {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text.to_owned()
        }
    };
    let mut out = header.iter().map(|field| cell(field)).collect::<Vec<_>>().join(",") + "\n";
    for row in rows {
        let Value::Record(fields) = row else { return Err(wrong_kind()) };
        let cells: Vec<String> = header
            .iter()
            .map(|name| match fields.iter().find(|(field, _)| field == name).map(|(_, value)| value) {
                None | Some(Value::Null) => String::new(),
                Some(inner @ (Value::List(_) | Value::Record(_))) => cell(&inner.to_json().to_string()),
                Some(other) => cell(&other.text().unwrap_or_default()),
            })
            .collect();
        out.push_str(&(cells.join(",") + "\n"));
    }
    Ok(out)
}

/// A number as text: `3`, not `3.0`.
fn number_text(number: f64) -> String {
    if number.fract() == 0. && number.abs() < 1e15 { format!("{}", number as i64) } else { number.to_string() }
}

/// A problem with the test itself: a value of the wrong kind.
fn wrong(message: impl Into<String>) -> Problem {
    Problem::error(message)
}

/// The seeded random numbers of a test: splitmix64, so a seed picks the
/// same values on every machine.
#[derive(Clone, Debug)]
pub struct Random(u64);

impl Random {
    /// A test's own numbers: the run's seed with its name, so a test picks
    /// the same values whatever runs with it.
    pub fn for_test(seed: u64, test: &str) -> Self {
        // FNV-1a: stable from build to build, unlike std's hasher.
        let name = test
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
        Self(seed ^ name)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// 0 up to `count`, not `count`.
    fn below(&mut self, count: u64) -> u64 {
        // The few values past the last whole multiple would favour the
        // low numbers.
        let zone = u64::MAX - u64::MAX % count;
        loop {
            let value = self.next();
            if value < zone {
                return value % count;
            }
        }
    }
}

/// A run's seed when `--seed` doesn't give one.
pub fn new_seed() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let mut random = Random(now.as_nanos() as u64 ^ u64::from(std::process::id()).rotate_left(32));
    // Short enough to type back.
    random.next() % 1_000_000_000
}

/// A test's variables and random numbers, from line to line.
pub struct Scope {
    vars: HashMap<String, Value>,
    random: Random,
    /// The test file's folder, where `shell` commands run.
    folder: PathBuf,
    /// When the test began, in ms: what `now` is all through it.
    now: i64,
    /// Whether `now` was read, and whether the report has said it yet.
    now_read: bool,
    now_said: bool,
    /// The run's secrets, masked in what `save` writes.
    secrets: Vec<Vars>,
    /// Secrets an `http` request sent or got (an `Authorization` header, a
    /// `token` field), which the report and what `save` writes show as `***`.
    learned: Vec<String>,
    /// Certificates `http` trusts in place of the webpki roots: a test's own.
    roots: Vec<Certificate<'static>>,
}

/// What a value line did, for the report.
pub enum Done {
    /// It holds, or the value was named: what the report adds.
    Shown(Option<String>),
    /// `type` or `set`: the step to play, and the value it got.
    Play(Box<slate::steps::Step>, String),
    /// `save`: what to write to the run folder, under this name.
    Save { name: String, contents: String, shown: String },
}

impl Scope {
    pub fn new(seed: u64, test: &str, test_file: &Path) -> Self {
        let folder = test_file.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64 * 1000);
        Self {
            vars: HashMap::new(),
            random: Random::for_test(seed, test),
            folder: folder.to_owned(),
            now,
            now_read: false,
            now_said: false,
            secrets: Vec::new(),
            learned: Vec::new(),
            roots: Vec::new(),
        }
    }

    /// Masks `secrets`' values in what `save` writes.
    pub fn hiding(mut self, secrets: &[Vars]) -> Self {
        self.secrets = secrets.to_vec();
        self
    }

    /// `text` with the run's secrets, and those `http` sent or got, masked.
    fn hide(&self, text: &str) -> String {
        self.masked(&self.secrets.iter().fold(text.to_owned(), |text, vars| vars.redact(&text)))
    }

    /// `value` with a secret's value in its text masked, before it's
    /// written (so a secret that JSON would escape is masked too).
    fn mask(&self, value: &Value) -> Value {
        if self.secrets.is_empty() && self.learned.is_empty() {
            return value.clone();
        }
        match value {
            Value::Text(text) => Value::Text(self.hide(text)),
            Value::List(items) => Value::List(items.iter().map(|item| self.mask(item)).collect()),
            Value::Record(fields) => {
                Value::Record(fields.iter().map(|(name, item)| (self.hide(name), self.mask(item))).collect())
            }
            other => other.clone(),
        }
    }

    /// How the report shows `value`, in at most `most` characters: masked
    /// before it's cut, as a secret cut in two no longer matches.
    fn show(&self, value: &Value, most: usize) -> String {
        self.mask(value).show_to(most)
    }

    /// `text` with the secrets `http` sent or got as `***`, for the report.
    pub fn masked(&self, text: &str) -> String {
        self.learned.iter().fold(text.to_owned(), |text, secret| text.replace(secret.as_str(), "***"))
    }

    /// Keeps `secret` from the report, as written, quoted the way a report
    /// shows text, and URL-encoded. Anything shorter than 4 characters is
    /// too short to mask without mangling the rest.
    fn learn(&mut self, secret: &str) {
        if secret.chars().count() < 4 {
            return;
        }
        let quoted = format!("{secret:?}");
        for form in [secret.to_owned(), quoted[1..quoted.len() - 1].to_owned(), http::encode(secret)] {
            if !self.learned.contains(&form) {
                self.learned.push(form);
            }
        }
        // The longest first, so a secret inside another masks after it.
        self.learned.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    }

    /// Learns the text under each secret name in a record or list, at any
    /// depth: `{ token: "…" }`, `[{ password: "…" }]`.
    fn learn_fields(&mut self, value: &Value) {
        match value {
            Value::Record(fields) => {
                for (name, value) in fields {
                    match value {
                        Value::Text(text) if http::secret_name(name) => self.learn(text),
                        value => self.learn_fields(value),
                    }
                }
            }
            Value::List(items) => items.iter().for_each(|item| self.learn_fields(item)),
            _ => {}
        }
    }

    /// Trusts these certificates in place of the webpki roots.
    #[cfg(test)]
    fn trust(&mut self, roots: Vec<Certificate<'static>>) {
        self.roots = roots;
    }

    /// Works out a value. `tree` reads the app's tree now.
    pub fn eval(&mut self, expr: &Expr, tree: &mut dyn FnMut() -> Result<Tree, Problem>) -> Result<Value, Problem> {
        Env::new(self, tree).value(expr)
    }

    /// Gives a variable a value.
    pub fn set(&mut self, name: &str, value: Value) {
        self.vars.insert(name.to_owned(), value);
    }

    /// Puts `vars` in place of the variables there are, giving those back:
    /// a function plays with its own.
    pub fn swap_vars(&mut self, vars: HashMap<String, Value>) -> HashMap<String, Value> {
        std::mem::replace(&mut self.vars, vars)
    }

    /// Works out a value line. `tree` reads the app's tree now. The first
    /// line that reads `now` says what it was, for the report.
    pub fn run(
        &mut self,
        statement: &Statement,
        code: &str,
        tree: &mut dyn FnMut() -> Result<Tree, Problem>,
    ) -> Result<Done, Problem> {
        let done = self.run_line(statement, code, tree)?;
        if !self.now_read || self.now_said {
            return Ok(done);
        }
        self.now_said = true;
        let said = format!("now is {}", clock::iso(self.now));
        let add =
            |shown: String| if shown.contains(&clock::iso(self.now)) { shown } else { format!("{shown} ({said})") };
        Ok(match done {
            Done::Shown(shown) => Done::Shown(Some(shown.map_or(said.clone(), add))),
            Done::Play(step, shown) => Done::Play(step, add(shown)),
            Done::Save { name, contents, shown } => Done::Save { name, contents, shown: add(shown) },
        })
    }

    fn run_line(
        &mut self,
        statement: &Statement,
        code: &str,
        tree: &mut dyn FnMut() -> Result<Tree, Problem>,
    ) -> Result<Done, Problem> {
        use slate::steps::{NodeValue, SetValue, Step};
        match statement {
            Statement::Let { name, value } => {
                let value = Env::new(self, tree).value(value)?;
                let shown = self.show(&value, SHOWN);
                self.vars.insert(name.clone(), value);
                Ok(Done::Shown(Some(shown)))
            }
            Statement::Expect { cond, within: None } => {
                Env::new(self, tree).holds(cond, code)?;
                Ok(Done::Shown(None))
            }
            Statement::Expect { cond, within: Some(timeout) } => {
                let deadline = Instant::now() + Duration::from_millis(*timeout);
                loop {
                    match Env::new(self, tree).holds(cond, code) {
                        Ok(()) => return Ok(Done::Shown(None)),
                        Err(problem) if problem.kind == Kind::Error || !cond.reads_tree() => return Err(problem),
                        Err(problem) if Instant::now() >= deadline => {
                            let waited = Duration::from_millis(*timeout).as_secs_f64();
                            return Err(Problem {
                                message: format!("{} (after {waited}s)", problem.message),
                                ..problem
                            });
                        }
                        Err(_) => std::thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now()))),
                    }
                }
            }
            // The test never got to judge the app: an error, not a failure.
            Statement::Assume(cond) => {
                Env::new(self, tree).holds(cond, code).map_err(|problem| Problem { kind: Kind::Error, ..problem })?;
                Ok(Done::Shown(None))
            }
            Statement::Type(value) => {
                let value = Env::new(self, tree).value(value)?;
                let text = value.text()?;
                Ok(Done::Play(Box::new(Step::Type(text)), self.show(&value, SHOWN)))
            }
            Statement::Set { node, value } => {
                let value = Env::new(self, tree).value(value)?;
                let set = match &value {
                    Value::Number(number) => NodeValue::Number(*number),
                    other => NodeValue::Text(other.text()?),
                };
                let shown = self.show(&value, SHOWN);
                Ok(Done::Play(Box::new(Step::SetValue(SetValue { node: node.clone(), value: set })), shown))
            }
            Statement::Log(value) => {
                let value = Env::new(self, tree).value(value)?;
                Ok(Done::Shown(Some(self.show(&value, LOGGED))))
            }
            Statement::Save { value, name } => {
                let value = Env::new(self, tree).value(value)?;
                slate::test_lang::values::check_save_name(name).map_err(wrong)?;
                let contents = self.hide(&save_contents(&self.mask(&value), name)?);
                let shown = format!("{} bytes", contents.len());
                Ok(Done::Save { name: name.clone(), contents, shown })
            }
        }
    }

    /// Whether `cond` holds, as an `if` asks: a value that isn't there (no
    /// such node, an empty list) is no; one that's wrong is the problem.
    pub fn test(&mut self, cond: &Cond, tree: &mut dyn FnMut() -> Result<Tree, Problem>) -> Result<bool, Problem> {
        match Env::new(self, tree).test(cond) {
            Err(problem) if problem.kind == Kind::Failure => Ok(false),
            other => other,
        }
    }
}

/// One line's work: the scope, and the tree read once for the line.
struct Env<'s, 't> {
    scope: &'s mut Scope,
    fetch: &'t mut dyn FnMut() -> Result<Tree, Problem>,
    tree: Option<Tree>,
    /// The item a stage or a find's field works on.
    item: Option<Value>,
}

impl<'s, 't> Env<'s, 't> {
    fn new(scope: &'s mut Scope, fetch: &'t mut dyn FnMut() -> Result<Tree, Problem>) -> Self {
        Self { scope, fetch, tree: None, item: None }
    }

    fn tree(&mut self) -> Result<&Tree, Problem> {
        if self.tree.is_none() {
            self.tree = Some((self.fetch)()?);
        }
        Ok(self.tree.as_ref().expect("just read"))
    }

    /// Works `value` out with `item` as `it`.
    fn with_item(&mut self, item: Value, value: &Expr) -> Result<Value, Problem> {
        let outer = self.item.replace(item);
        let result = self.value(value);
        self.item = outer;
        result
    }

    fn value(&mut self, value: &Expr) -> Result<Value, Problem> {
        Ok(match value {
            Expr::Text(text) => Value::Text(text.clone()),
            Expr::Number(number) => Value::Number(*number),
            Expr::Bool(value) => Value::Bool(*value),
            Expr::List(items) => Value::List(items.iter().map(|item| self.value(item)).collect::<Result<_, _>>()?),
            Expr::Record(fields) => Value::Record(
                fields
                    .iter()
                    .map(|(name, value)| Ok((name.clone(), self.value(value)?)))
                    .collect::<Result<_, Problem>>()?,
            ),
            Expr::Var(name) => self
                .scope
                .vars
                .get(name)
                .cloned()
                .ok_or_else(|| wrong(format!("{name} has no value yet: its let didn't play")))?,
            Expr::Item => self.item.clone().ok_or_else(|| wrong("it is only in a pipeline's stage"))?,
            Expr::Field(value, name) => {
                let value = self.value(value)?;
                field(&value, name)?
            }
            Expr::Read(read, target) => self.read(*read, target)?,
            Expr::Find { node, fields } => {
                let nodes = self.nodes(node)?;
                let Some(fields) = fields else {
                    return Ok(Value::List(nodes.into_iter().map(|node| Value::Node(Box::new(bare(node)))).collect()));
                };
                // Each match keeps its children while its fields are read
                // from inside it; what the record keeps is bare.
                let mut found = Vec::new();
                for node in nodes {
                    let record = Expr::Record(fields.clone());
                    found.push(keep_bare(self.with_item(Value::Node(Box::new(node)), &record)?));
                }
                Value::List(found)
            }
            Expr::Shell { format, command, env, input, timeout } => {
                let mut vars = Vec::new();
                for (name, value) in env {
                    vars.push((name.clone(), self.value(value)?.as_argument()));
                }
                let input = match input {
                    Some(value) => Some(self.value(value)?.as_argument()),
                    None => None,
                };
                let run = Shell {
                    command,
                    folder: &self.scope.folder,
                    env: vars,
                    input,
                    timeout: timeout.map_or(SHELL_TIMEOUT, |ms| Duration::from_millis(ms as u64)),
                    cap: SHELL_OUTPUT,
                    errors: if *format == Format::Result { SHELL_OUTPUT } else { SHELL_ERRORS },
                    fails: *format != Format::Result,
                };
                let ran = run.run()?;
                if *format == Format::Result {
                    let text = |bytes: &[u8]| Value::Text(String::from_utf8_lossy(bytes).into_owned());
                    Value::Record(vec![
                        ("code".into(), Value::Number(f64::from(ran.code))),
                        ("stdout".into(), text(&ran.stdout)),
                        ("stderr".into(), text(&ran.stderr)),
                    ])
                } else {
                    let output = String::from_utf8(ran.stdout)
                        .map_err(|_| wrong(format!("shell {command:?}: its output isn't UTF-8")))?;
                    parse_output(*format, &output).map_err(|problem| wrong(format!("shell {command:?}: {problem}")))?
                }
            }
            Expr::Random(list) => {
                let list = self.value(list)?;
                let items = list.list("random")?;
                if items.is_empty() {
                    return Err(wrong("random has no items to pick from"));
                }
                items[self.scope.random.below(items.len() as u64) as usize].clone()
            }
            Expr::RandomBetween(low, high) => {
                let whole = |value: Value| {
                    value
                        .number()
                        .filter(|number| number.fract() == 0. && number.abs() < 1e15)
                        .ok_or_else(|| wrong(format!("random between takes whole numbers, not {}", value.show())))
                };
                let (low, high) = (whole(self.value(low)?)?, whole(self.value(high)?)?);
                if low > high {
                    return Err(wrong(format!("random between {} and {}: the first is the lower", low, high)));
                }
                let span = (high - low) as u64 + 1;
                Value::Number(low + self.scope.random.below(span) as f64)
            }
            Expr::Math(left, op, right) => {
                let (left, right) = (self.value(left)?, self.value(right)?);
                math(&left, *op, &right)?
            }
            Expr::Negate(value) => {
                let value = self.value(value)?;
                Value::Number(-value.number().ok_or_else(|| wrong(format!("- takes a number, not {}", value.show())))?)
            }
            Expr::Pipe(value, stages) => {
                let mut value = self.value(value)?;
                for stage in stages {
                    value = self.stage(value, stage)?;
                }
                value
            }
            Expr::Index(value, at) => {
                let (value, at) = (self.value(value)?, self.value(at)?);
                index(&value, &at)?
            }
            Expr::Slice(value, from, to) => {
                let (value, from, to) = (self.value(value)?, self.value(from)?, self.value(to)?);
                slice(&value, &from, &to)?
            }
            Expr::Null => Value::Null,
            Expr::Coalesce(value, fallback) => match self.optional(value)? {
                Some(found) if found != Value::Null => found,
                _ => self.value(fallback)?,
            },
            Expr::Now => {
                self.scope.now_read = true;
                Value::Time(self.scope.now)
            }
            Expr::Uuid => {
                let (high, low) = (self.scope.random.next(), self.scope.random.next());
                Value::Text(invent::uuid(high, low))
            }
            Expr::Date(text) => {
                let value = self.value(text)?;
                match value {
                    Value::Time(_) => value,
                    other => {
                        let text = other.text().map_err(|_| wrong(format!("date takes text, not {}", other.show())))?;
                        Value::Time(clock::parse(&text).map_err(wrong)?)
                    }
                }
            }
            Expr::Duration(ms) => Value::Span(*ms),
            Expr::File { format, path } => {
                let file = self.scope.folder.join(path);
                let said = |problem: String| wrong(format!("file {path:?}: {problem}"));
                let opened = std::fs::File::open(&file).map_err(|error| match error.kind() {
                    std::io::ErrorKind::NotFound => said(format!("no such file in {}", self.scope.folder.display())),
                    _ => said(error.to_string()),
                })?;
                let mut bytes = Vec::new();
                opened.take(FILE_MOST + 1).read_to_end(&mut bytes).map_err(|error| said(error.to_string()))?;
                if bytes.len() as u64 > FILE_MOST {
                    return Err(said(format!("it's over the {} KiB a file may be", FILE_MOST >> 10)));
                }
                let text = String::from_utf8(bytes).map_err(|_| said("it isn't UTF-8".to_owned()))?;
                parse_output(*format, &text).map_err(said)?
            }
            Expr::Env(name, default) => match std::env::var(name) {
                Ok(value) => Value::Text(value),
                Err(std::env::VarError::NotUnicode(_)) => return Err(wrong(format!("env({name:?}) isn't UTF-8"))),
                Err(std::env::VarError::NotPresent) => match default {
                    Some(default) => self.value(default)?,
                    None => {
                        return Err(wrong(format!(
                            "env({name:?}) isn't set: give it a default, like env({name:?}, \"…\")"
                        )));
                    }
                },
            },
            Expr::Fake(fake) => {
                let random = &mut self.scope.random;
                let below = &mut |count| random.below(count);
                Value::Text(match fake {
                    Fake::Email => invent::email(below),
                    Fake::Name => invent::name(below),
                    Fake::Text(length) => invent::text(*length, below),
                    Fake::Digits(length) => invent::digits(*length, below),
                })
            }
            Expr::Http { method, url, headers, body, timeout } => {
                let said = format!("http {} {url:?}", method.name().to_ascii_lowercase());
                for secret in http::url_secrets(url) {
                    self.scope.learn(&secret);
                }
                let mut sent = Vec::new();
                for (name, value) in headers {
                    let value = self.value(value)?.as_argument();
                    if http::secret_name(name) {
                        http::secret_parts(name, &value).iter().for_each(|secret| self.scope.learn(secret));
                    }
                    sent.push((name.clone(), value));
                }
                let body = match body {
                    Some(value) => {
                        let value = self.value(value)?;
                        self.scope.learn_fields(&value);
                        if !sent.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-type")) {
                            let json = matches!(value, Value::List(_) | Value::Record(_));
                            let kind = if json { "application/json" } else { "text/plain; charset=utf-8" };
                            sent.push(("Content-Type".to_owned(), kind.to_owned()));
                        }
                        Some(value.as_argument().into_bytes())
                    }
                    None => None,
                };
                let request = http::Request {
                    method: *method,
                    url,
                    headers: sent,
                    body,
                    timeout: timeout.map_or(http::HTTP_TIMEOUT, |ms| Duration::from_millis(ms as u64)),
                    roots: &self.scope.roots,
                };
                let reply = http::send(request).map_err(|problem| wrong(format!("{said}: {problem}")))?;
                for (name, value) in &reply.headers {
                    if http::secret_name(name) {
                        http::secret_parts(name, value).iter().for_each(|secret| self.scope.learn(secret));
                    }
                }
                let body = if !reply.is_json() {
                    Value::Text(String::from_utf8_lossy(&reply.body).into_owned())
                } else if reply.body.iter().all(u8::is_ascii_whitespace) {
                    Value::Null
                } else {
                    let json = serde_json::from_slice(&reply.body)
                        .map_err(|error| wrong(format!("{said}: its reply says it's JSON, but it isn't: {error}")))?;
                    from_json(json)
                };
                self.scope.learn_fields(&body);
                Value::Record(vec![
                    ("status".into(), Value::Number(f64::from(reply.status))),
                    (
                        "headers".into(),
                        Value::Record(
                            reply.headers.into_iter().map(|(name, value)| (name, Value::Text(value))).collect(),
                        ),
                    ),
                    ("body".into(), body),
                ])
            }
        })
    }

    /// `value`, or None when it names a field or key that isn't there, which
    /// is what `??` takes the fallback for. Any other problem stays one.
    fn optional(&mut self, value: &Expr) -> Result<Option<Value>, Problem> {
        match value {
            Expr::Field(from, name) => Ok(match self.optional(from)? {
                Some(Value::Record(fields)) => {
                    fields.into_iter().find(|(field, _)| field == name).map(|(_, value)| value)
                }
                Some(Value::Null) | None => None,
                Some(other) => Some(field(&other, name)?),
            }),
            Expr::Index(from, at) => {
                let at = self.value(at)?;
                Ok(match (self.optional(from)?, &at) {
                    (Some(Value::Record(fields)), Value::Text(key)) => {
                        fields.into_iter().find(|(field, _)| field == key).map(|(_, value)| value)
                    }
                    (Some(Value::Null) | None, _) => None,
                    (Some(other), _) => Some(index(&other, &at)?),
                })
            }
            other => self.value(other).map(Some),
        }
    }

    /// The nodes a selector matches: in a find's fields, inside the node
    /// found; else in the whole tree.
    fn nodes(&mut self, target: &Target) -> Result<Vec<Node>, Problem> {
        if let Some(Value::Node(node)) = &self.item {
            let inside = Tree { nodes: node.children.clone() };
            return Ok(inside.matching(target).into_iter().cloned().collect());
        }
        Ok(self.tree()?.matching(target).into_iter().cloned().collect())
    }

    /// The one node a selector picks.
    fn one(&mut self, target: &Target) -> Result<Node, Problem> {
        let mut nodes = self.nodes(target)?;
        match nodes.len() {
            1 => Ok(nodes.remove(0)),
            0 => {
                let inside = if matches!(self.item, Some(Value::Node(_))) { " inside the node found" } else { "" };
                let nearest = match &self.item {
                    Some(Value::Node(_)) => Vec::new(),
                    _ => check::nearest(target, self.tree()?),
                };
                let nearest =
                    if nearest.is_empty() { String::new() } else { format!("; nearest: {}", nearest.join(", ")) };
                Err(Problem::failure(format!("no node is {}{inside}{nearest}", target.describe())))
            }
            many => Err(Problem::failure(format!(
                "{many} nodes are {}: {}; add a role, label or id, or pick one with first or nth 2",
                target.describe(),
                nodes.iter().take(5).map(Node::describe).collect::<Vec<_>>().join(", ")
            ))),
        }
    }

    fn read(&mut self, read: Read, target: &Target) -> Result<Value, Problem> {
        Ok(match read {
            Read::Count => Value::Number(self.nodes(target)?.len() as f64),
            Read::Text => Value::Text(check::text(&self.one(target)?).to_owned()),
            Read::Number => {
                let node = self.one(target)?;
                let text = check::text(&node);
                Value::Number(
                    check::number(text).ok_or_else(|| {
                        Problem::failure(format!("{} reads {text:?}, not a number", target.describe()))
                    })?,
                )
            }
            Read::Node => Value::Node(Box::new(bare(self.one(target)?))),
        })
    }

    fn stage(&mut self, value: Value, stage: &Stage) -> Result<Value, Problem> {
        Ok(match stage {
            Stage::Filter(cond) => {
                let mut kept = Vec::new();
                for item in value.list("filter")? {
                    let outer = self.item.replace(item.clone());
                    let holds = self.test(cond);
                    self.item = outer;
                    if holds? {
                        kept.push(item.clone());
                    }
                }
                Value::List(kept)
            }
            Stage::Sort { by, descending } => {
                let mut keyed = Vec::new();
                for item in value.list("sort")? {
                    let key = match by {
                        Some(by) => self.with_item(item.clone(), by)?,
                        None => item.clone(),
                    };
                    keyed.push((key, item.clone()));
                }
                let mut problem = None;
                keyed.sort_by(|(a, _), (b, _)| {
                    order(a, b).unwrap_or_else(|error| {
                        problem.get_or_insert(error);
                        std::cmp::Ordering::Equal
                    })
                });
                if let Some(problem) = problem {
                    return Err(wrong(format!("sort: {problem}")));
                }
                if *descending {
                    keyed.reverse();
                }
                Value::List(keyed.into_iter().map(|(_, item)| item).collect())
            }
            Stage::Map(map) => Value::List(
                value.list("map")?.iter().map(|item| self.with_item(item.clone(), map)).collect::<Result<_, _>>()?,
            ),
            Stage::Capture(pattern) => each_text(&value, &mut |text| {
                let found = pattern
                    .0
                    .captures(text)
                    .ok_or_else(|| Problem::failure(format!("{text:?} doesn't match /{}/", pattern.0.as_str())))?;
                let wanted = found.get(1).or_else(|| found.get(0)).expect("a match has its whole");
                Ok(Value::Text(wanted.as_str().to_owned()))
            })?,
            Stage::AsNumber => each(&value, &mut |item| {
                item.number()
                    .map(Value::Number)
                    .ok_or_else(|| Problem::failure(format!("{} isn't a number", item.show())))
            })?,
            Stage::AsText => each(&value, &mut |item| item.text().map(Value::Text))?,
            Stage::Trim => each_text(&value, &mut |text| Ok(Value::Text(text.trim().to_owned())))?,
            Stage::Upper => each_text(&value, &mut |text| Ok(Value::Text(text.to_uppercase())))?,
            Stage::Lower => each_text(&value, &mut |text| Ok(Value::Text(text.to_lowercase())))?,
            Stage::Replace(pattern, with) => {
                // As written: a `$` in it isn't a group.
                let with = self.value(with)?.text()?.replace('$', "$$");
                each_text(&value, &mut |text| Ok(Value::Text(pattern.0.replace_all(text, with.as_str()).into_owned())))?
            }
            Stage::Lines => Value::List(
                value
                    .text()?
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .map(|line| Value::Text(line.into()))
                    .collect(),
            ),
            Stage::First | Stage::Last => {
                let items = value.list(if *stage == Stage::First { "first" } else { "last" })?;
                let item = if *stage == Stage::First { items.first() } else { items.last() };
                item.cloned().ok_or_else(|| Problem::failure("the list is empty"))?
            }
            Stage::Count => Value::Number(value.list("count")?.len() as f64),
            Stage::Keys => match &value {
                Value::Record(fields) => {
                    Value::List(fields.iter().map(|(name, _)| Value::Text(name.clone())).collect())
                }
                other => return Err(wrong(format!("keys takes a record, not {}: {}", other.kind(), other.show()))),
            },
            Stage::Values => match &value {
                Value::Record(fields) => Value::List(fields.iter().map(|(_, value)| value.clone()).collect()),
                other => return Err(wrong(format!("values takes a record, not {}: {}", other.kind(), other.show()))),
            },
            Stage::Has(wanted) => {
                let wanted = self.value(wanted)?;
                Value::Bool(match &value {
                    Value::Record(fields) => fields.iter().any(|(name, _)| Value::Text(name.clone()) == wanted),
                    Value::List(items) => items.iter().any(|item| equal(item, &wanted)),
                    other => {
                        return Err(wrong(format!(
                            "has takes a record or a list, not {}: {}",
                            other.kind(),
                            other.show()
                        )));
                    }
                })
            }
            Stage::Join(separator) => {
                let separator = self.value(separator)?.text()?;
                let items = value.list("join")?.iter().map(Value::text).collect::<Result<Vec<_>, _>>()?;
                Value::Text(items.join(&separator))
            }
            Stage::Split(separator) => {
                let separator = self.value(separator)?.text()?;
                if separator.is_empty() {
                    return Err(wrong("split needs a separator that isn't empty"));
                }
                Value::List(
                    value.text()?.split(separator.as_str()).map(|piece| Value::Text(piece.to_owned())).collect(),
                )
            }
            Stage::Unique => {
                let mut kept: Vec<Value> = Vec::new();
                for item in value.list("unique")? {
                    if !kept.iter().any(|seen| equal(seen, item)) {
                        kept.push(item.clone());
                    }
                }
                Value::List(kept)
            }
            Stage::Sum => Value::Number(numbers(&value, "sum")?.iter().sum()),
            Stage::Min | Stage::Max => {
                let name = if *stage == Stage::Min { "min" } else { "max" };
                let numbers = numbers(&value, name)?;
                let picked =
                    numbers.iter().copied().reduce(|a, b| if *stage == Stage::Min { a.min(b) } else { a.max(b) });
                Value::Number(picked.ok_or_else(|| Problem::failure(format!("{name} of an empty list")))?)
            }
            Stage::Round(places) => {
                let scale = 10f64.powi(*places as i32);
                each(&value, &mut |item| {
                    let number =
                        item.number().ok_or_else(|| wrong(format!("round takes numbers, not {}", item.show())))?;
                    Ok(Value::Number((number * scale).round() / scale))
                })?
            }
            Stage::Length => match &value {
                Value::List(items) => Value::Number(items.len() as f64),
                Value::Null => Value::Number(0.),
                other => Value::Number(other.text()?.chars().count() as f64),
            },
            Stage::Flatten => {
                let mut flat = Vec::new();
                for item in value.list("flatten")? {
                    match item {
                        Value::List(inner) => flat.extend(inner.iter().cloned()),
                        other => flat.push(other.clone()),
                    }
                }
                Value::List(flat)
            }
            Stage::Format(pattern) => {
                let pattern = self.value(pattern)?.text()?;
                each(&value, &mut |item| match item {
                    Value::Time(ms) => clock::format(*ms, &pattern).map(Value::Text).map_err(wrong),
                    other => Err(wrong(format!(
                        "format takes a date-time, like now or date \"2026-01-05\", not {}",
                        other.show()
                    ))),
                })?
            }
        })
    }

    /// Whether `cond` holds, as a filter asks.
    fn test(&mut self, cond: &Cond) -> Result<bool, Problem> {
        let left = self.value(&cond.left)?;
        Ok(self.verdict(&left, cond)?.is_none())
    }

    /// How the report shows `value`: masked, then cut.
    fn show(&self, value: &Value) -> String {
        self.scope.show(value, SHOWN)
    }

    /// Checks `cond`: a failure saying what was there when it doesn't hold.
    fn holds(&mut self, cond: &Cond, code: &str) -> Result<(), Problem> {
        let left = self.value(&cond.left)?;
        match self.verdict(&left, cond)? {
            None => Ok(()),
            Some((reason, expected)) => {
                let what = code.trim_start_matches("expect ").trim_start_matches("wait for ");
                Err(Problem {
                    kind: Kind::Failure,
                    message: format!("{what}: {reason}"),
                    expected,
                    actual: Some(self.show(&left)),
                })
            }
        }
    }

    /// None when `cond` holds for `left`; else why not, and what was wanted.
    fn verdict(&mut self, left: &Value, cond: &Cond) -> Result<Option<(String, Option<String>)>, Problem> {
        let shown = self.show(left);
        let (holds, reason, expected) = match &cond.test {
            None => match left {
                Value::Bool(value) => (*value, format!("{shown} is false"), Some("true".into())),
                other => return Err(wrong(format!("a condition is true or false, not {}: {shown}", other.kind()))),
            },
            Some(Test::Compare(compare, right)) => {
                let right = self.value(right)?;
                let holds = match compare {
                    Compare::Equal => equal(left, &right),
                    Compare::NotEqual => !equal(left, &right),
                    _ => {
                        let order = order(left, &right).map_err(wrong)?;
                        match compare {
                            Compare::AtLeast => order.is_ge(),
                            Compare::AtMost => order.is_le(),
                            Compare::Greater => order.is_gt(),
                            _ => order.is_lt(),
                        }
                    }
                };
                let words = match compare {
                    Compare::Equal => "isn't",
                    Compare::NotEqual => "is",
                    Compare::AtLeast => "is less than",
                    Compare::AtMost => "is more than",
                    Compare::Greater => "isn't more than",
                    Compare::Less => "isn't less than",
                };
                (
                    holds,
                    format!("{shown} {words} {}", self.show(&right)),
                    Some(format!("{} {}", compare.mark(), self.show(&right))),
                )
            }
            Some(Test::Between(low, high)) => {
                let (low, high) = (self.value(low)?, self.value(high)?);
                let holds = order(left, &low).map_err(wrong)?.is_ge() && order(left, &high).map_err(wrong)?.is_le();
                let wanted = format!("between {} and {}", self.show(&low), self.show(&high));
                (holds, format!("{shown} isn't {wanted}"), Some(wanted))
            }
            Some(Test::Contains(item)) => {
                let item = self.value(item)?;
                let holds = match left {
                    Value::List(items) => items.iter().any(|each| equal(each, &item)),
                    Value::Record(fields) => fields.iter().any(|(name, _)| Value::Text(name.clone()) == item),
                    other => other.text()?.contains(&item.text()?),
                };
                (
                    holds,
                    format!("{shown} doesn't contain {}", self.show(&item)),
                    Some(format!("contains {}", self.show(&item))),
                )
            }
            Some(Test::StartsWith(start)) => {
                let start = self.value(start)?;
                let holds = left.text()?.starts_with(&start.text()?);
                (
                    holds,
                    format!("{shown} doesn't start with {}", self.show(&start)),
                    Some(format!("starts with {}", self.show(&start))),
                )
            }
            Some(Test::Matches(pattern)) => {
                let holds = pattern.0.is_match(&left.text()?);
                let wanted = format!("matches /{}/", pattern.0.as_str());
                (holds, format!("{shown} doesn't match /{}/", pattern.0.as_str()), Some(wanted))
            }
            Some(Test::Empty) => {
                let empty = match left {
                    Value::Null => true,
                    Value::List(items) => items.is_empty(),
                    Value::Record(fields) => fields.is_empty(),
                    other => other.text()?.is_empty(),
                };
                (empty, format!("{shown} isn't empty"), Some("empty".into()))
            }
        };
        if holds != cond.not {
            return Ok(None);
        }
        Ok(Some(if cond.not {
            (format!("{shown} does what `not` rules out"), expected.map(|wanted| format!("not {wanted}")))
        } else {
            (reason, expected)
        }))
    }
}

/// A node without its children, as a value keeps it.
fn bare(mut node: Node) -> Node {
    node.children.clear();
    node
}

/// `value` with each node in it bare.
fn keep_bare(value: Value) -> Value {
    match value {
        Value::Node(node) => Value::Node(Box::new(bare(*node))),
        Value::List(items) => Value::List(items.into_iter().map(keep_bare).collect()),
        Value::Record(fields) => {
            Value::Record(fields.into_iter().map(|(name, value)| (name, keep_bare(value))).collect())
        }
        other => other,
    }
}

/// A record's field, a node's property, or the field of each of a list's
/// items.
fn field(value: &Value, name: &str) -> Result<Value, Problem> {
    match value {
        Value::Record(fields) => {
            fields.iter().find(|(field, _)| field == name).map(|(_, value)| value.clone()).ok_or_else(|| {
                let names: Vec<&str> = fields.iter().map(|(field, _)| field.as_str()).collect();
                wrong(format!("the record has no {name}: it has {}", names.join(", ")))
            })
        }
        Value::Node(node) => node_field(node, name),
        Value::List(items) => Ok(Value::List(items.iter().map(|item| field(item, name)).collect::<Result<_, _>>()?)),
        other => Err(wrong(format!("{} has no fields: .{name} on {}", other.kind(), other.show()))),
    }
}

/// A position in a list of `len`: from 0, negative from the end.
fn position(at: &Value, len: usize) -> Result<usize, Problem> {
    let whole = at
        .number()
        .filter(|number| number.fract() == 0. && number.abs() < 1e15)
        .ok_or_else(|| wrong(format!("an index is a whole number, not {}", at.show())))? as i64;
    let place = if whole < 0 { whole + len as i64 } else { whole };
    if place < 0 || place >= len as i64 {
        return Err(wrong(format!("index {whole} is out of range: the list has {len} item{}", plural(len))));
    }
    Ok(place as usize)
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// `value[at]`: a list's item, or a record's field by its key.
fn index(value: &Value, at: &Value) -> Result<Value, Problem> {
    match (value, at) {
        (Value::List(items), _) => Ok(items[position(at, items.len())?].clone()),
        (Value::Record(_) | Value::Node(_), Value::Text(key)) => field(value, key),
        (Value::Record(_) | Value::Node(_), _) => {
            Err(wrong(format!("a record is indexed by a key in quotes, not {}", at.show())))
        }
        (other, _) => Err(wrong(format!("{} can't be indexed: [{}] on {}", other.kind(), at.show(), other.show()))),
    }
}

/// `value[from..to]`, both ends in.
fn slice(value: &Value, from: &Value, to: &Value) -> Result<Value, Problem> {
    let Value::List(items) = value else {
        return Err(wrong(format!("only a list has a range: [{}..{}] on {}", from.show(), to.show(), value.show())));
    };
    let (first, last) = (position(from, items.len())?, position(to, items.len())?);
    if first > last {
        return Err(wrong(format!("the range {}..{} runs backwards", from.show(), to.show())));
    }
    Ok(Value::List(items[first..=last].to_vec()))
}

const NODE_FIELDS: &str = "role, id, label, value, text, hint, selected, checked, expanded, enabled, disabled, focused, busy, invalid, current, hidden, frame, x, y, width, height, center";

fn node_field(node: &Node, name: &str) -> Result<Value, Problem> {
    let text = |value: &Option<String>| Value::Text(value.clone().unwrap_or_default());
    if let Some((_, state)) = NODE_STATES.iter().find(|(state, _)| *state == name) {
        return Ok(Value::Bool(node.is(*state)));
    }
    Ok(match name {
        "role" => Value::Text(node.role.clone()),
        "id" => text(&node.id),
        "label" => text(&node.label),
        "value" => text(&node.value),
        "text" => Value::Text(check::text(node).to_owned()),
        "hint" => text(&node.hint),
        "enabled" => Value::Bool(node.enabled),
        "hidden" => Value::Bool(node.hidden),
        "frame" => Value::Record(vec![
            ("x".into(), Value::Number(node.frame.x.into())),
            ("y".into(), Value::Number(node.frame.y.into())),
            ("width".into(), Value::Number(node.frame.width.into())),
            ("height".into(), Value::Number(node.frame.height.into())),
        ]),
        "x" => Value::Number(node.frame.x.into()),
        "y" => Value::Number(node.frame.y.into()),
        "width" => Value::Number(node.frame.width.into()),
        "height" => Value::Number(node.frame.height.into()),
        "center" => Value::Record(vec![
            ("x".into(), Value::Number((node.frame.x + node.frame.width / 2.).into())),
            ("y".into(), Value::Number((node.frame.y + node.frame.height / 2.).into())),
        ]),
        _ => return Err(wrong(format!("a node has no {name}: it has {NODE_FIELDS}"))),
    })
}

/// A list's items as numbers, for `sum`, `min` and `max`.
fn numbers(value: &Value, stage: &str) -> Result<Vec<f64>, Problem> {
    value
        .list(stage)?
        .iter()
        .map(|item| item.number().ok_or_else(|| wrong(format!("{stage} takes numbers, not {}", item.show()))))
        .collect()
}

/// Text stages go over each of a list's items.
fn each(value: &Value, apply: &mut dyn FnMut(&Value) -> Result<Value, Problem>) -> Result<Value, Problem> {
    match value {
        Value::List(items) => Ok(Value::List(items.iter().map(apply).collect::<Result<_, _>>()?)),
        other => apply(other),
    }
}

fn each_text(value: &Value, apply: &mut dyn FnMut(&str) -> Result<Value, Problem>) -> Result<Value, Problem> {
    each(value, &mut |item| apply(&item.text()?))
}

/// Whether two values are the same: numbers by value (text that reads as a
/// number too), a node by its text.
fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::List(a), Value::List(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal(a, b)),
        (Value::Record(a), Value::Record(b)) => {
            a.len() == b.len()
                && a.iter().all(|(name, value)| b.iter().any(|(other, b)| other == name && equal(value, b)))
        }
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Null, Value::Null) => true,
        (Value::Node(a), Value::Node(b)) => a == b,
        (Value::Time(a), Value::Time(b)) | (Value::Span(a), Value::Span(b)) => a == b,
        // A date-time and text that reads as one.
        (Value::Time(time), Value::Text(text)) | (Value::Text(text), Value::Time(time)) => {
            clock::parse(text).is_ok_and(|read| read == *time)
        }
        (Value::Number(_), _) | (_, Value::Number(_)) => match (a.number(), b.number()) {
            (Some(a), Some(b)) => (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.),
            _ => false,
        },
        (Value::Text(_) | Value::Node(_), Value::Text(_) | Value::Node(_)) => {
            a.text().ok().zip(b.text().ok()).is_some_and(|(a, b)| a == b)
        }
        _ => false,
    }
}

/// How two values sort: numbers by value, text by its characters.
fn order(a: &Value, b: &Value) -> Result<std::cmp::Ordering, String> {
    if (matches!(a, Value::Number(_)) || matches!(b, Value::Number(_)))
        && let (Some(a), Some(b)) = (a.number(), b.number())
    {
        return Ok(a.total_cmp(&b));
    }
    match (a, b) {
        (Value::Time(a), Value::Time(b)) | (Value::Span(a), Value::Span(b)) => Ok(a.cmp(b)),
        (Value::Time(time), Value::Text(text)) => Ok(time.cmp(&clock::parse(text)?)),
        (Value::Text(text), Value::Time(time)) => Ok(clock::parse(text)?.cmp(time)),
        (Value::Text(_) | Value::Node(_), Value::Text(_) | Value::Node(_)) => {
            Ok(a.text().map_err(|problem| problem.message)?.cmp(&b.text().map_err(|problem| problem.message)?))
        }
        _ => Err(format!("{} and {} don't compare", a.show(), b.show())),
    }
}

fn math(left: &Value, op: Op, right: &Value) -> Result<Value, Problem> {
    let numbers = left.number().zip(right.number());
    match (op, left, right) {
        (Op::Add, Value::Time(at), Value::Span(span)) | (Op::Add, Value::Span(span), Value::Time(at)) => {
            return Ok(Value::Time(at + span));
        }
        (Op::Subtract, Value::Time(at), Value::Span(span)) => return Ok(Value::Time(at - span)),
        (Op::Subtract, Value::Time(a), Value::Time(b)) => return Ok(Value::Span(a - b)),
        (Op::Add, Value::Span(a), Value::Span(b)) => return Ok(Value::Span(a + b)),
        (Op::Subtract, Value::Span(a), Value::Span(b)) => return Ok(Value::Span(a - b)),
        (Op::Multiply, Value::Span(span), other) | (Op::Multiply, other, Value::Span(span))
            if other.number().is_some() =>
        {
            return Ok(Value::Span((*span as f64 * other.number().expect("checked")).round() as i64));
        }
        (Op::Divide, Value::Span(span), other) if other.number().is_some_and(|number| number != 0.) => {
            return Ok(Value::Span((*span as f64 / other.number().expect("checked")).round() as i64));
        }
        (Op::Add | Op::Subtract, Value::Time(_), Value::Number(_)) => {
            return Err(wrong(format!(
                "{} {} {}: add a unit to the number, like 3d, 2h, 30m, 10s, 500ms or 1w",
                left.show(),
                op.mark(),
                right.show()
            )));
        }
        (Op::Add, Value::List(a), Value::List(b)) => return Ok(Value::List(a.iter().chain(b).cloned().collect())),
        // Text joins, unless both sides read as numbers.
        (Op::Add, Value::Text(_), _) | (Op::Add, _, Value::Text(_))
            if !(matches!(left, Value::Number(_)) || matches!(right, Value::Number(_))) || numbers.is_none() =>
        {
            return Ok(Value::Text(left.text()? + &right.text()?));
        }
        _ => {}
    }
    let Some((a, b)) = numbers else {
        return Err(wrong(format!("{} {} {}: {} takes numbers", left.show(), op.mark(), right.show(), op.mark())));
    };
    Ok(Value::Number(match op {
        Op::Add => a + b,
        Op::Subtract => a - b,
        Op::Multiply => a * b,
        Op::Divide if b == 0. => return Err(wrong(format!("{} / 0 divides by zero", number_text(a)))),
        Op::Divide => a / b,
    }))
}

/// A command's output, as `format` reads it.
fn parse_output(format: Format, output: &str) -> Result<Value, String> {
    match format {
        Format::Text => Ok(Value::Text(output.trim_end_matches(['\n', '\r']).to_owned())),
        Format::Json => {
            let json: serde_json::Value =
                serde_json::from_str(output).map_err(|error| format!("its output isn't JSON: {error}"))?;
            Ok(from_json(json))
        }
        Format::Csv => csv(output),
        Format::Result => unreachable!("a result is made from the run, not read from its output"),
    }
}

fn from_json(json: serde_json::Value) -> Value {
    use serde_json::Value as Json;
    match json {
        Json::Null => Value::Null,
        Json::Bool(value) => Value::Bool(value),
        Json::Number(number) => Value::Number(number.as_f64().unwrap_or(f64::NAN)),
        Json::String(text) => Value::Text(text),
        Json::Array(items) => Value::List(items.into_iter().map(from_json).collect()),
        Json::Object(fields) => {
            Value::Record(fields.into_iter().map(|(name, value)| (name, from_json(value))).collect())
        }
    }
}

/// CSV with a header row: a record for each row after it, its cells as
/// text. Cells may be quoted, with `""` for a quote.
fn csv(text: &str) -> Result<Value, String> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if quoted {
        return Err("its output has a quoted cell with no closing \"".into());
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|row| !(row.len() == 1 && row[0].trim().is_empty()));
    let mut rows = rows.into_iter();
    let header = rows.next().ok_or("its output has no header row")?;
    let mut records = Vec::new();
    for (index, row) in rows.enumerate() {
        if row.len() != header.len() {
            return Err(format!("row {} has {} cells; the header has {}", index + 2, row.len(), header.len()));
        }
        records.push(Value::Record(
            header.iter().map(|name| name.trim().to_owned()).zip(row.into_iter().map(Value::Text)).collect(),
        ));
    }
    Ok(Value::List(records))
}

/// A `sh -c` command to run in `folder`, in a process group of its own: at
/// most `timeout`, at most `cap` printed, the whole group killed when it's
/// done.
pub struct Shell<'a> {
    pub command: &'a str,
    pub folder: &'a Path,
    pub env: Vec<(String, String)>,
    /// Written to its stdin, which then closes.
    pub input: Option<String>,
    pub timeout: Duration,
    pub cap: usize,
    /// How much of stderr is kept.
    pub errors: usize,
    /// Whether a non-zero exit is a problem.
    pub fails: bool,
}

/// What a command printed and how it ended.
pub struct Ran {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Shell<'_> {
    pub fn run(self) -> Result<Ran, Problem> {
        let Shell { command, folder, env, input, timeout, cap, errors: error_cap, fails } = self;
        let named = || format!("shell {command:?}");
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(folder)
            .envs(env)
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|error| wrong(format!("{}: couldn't start sh: {error}", named())))?;
        let group = child.id();
        // Written on a thread of its own: a command that never reads mustn't
        // hold this up. A closed pipe (it didn't want it) is fine.
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            std::thread::spawn(move || {
                use std::io::Write;
                let _ = stdin.write_all(input.as_bytes());
            });
        }
        let over = Arc::new(AtomicBool::new(false));
        let take = |pipe: Option<Box<dyn std::io::Read + Send>>, cap: usize, over: Option<Arc<AtomicBool>>| {
            std::thread::spawn(move || {
                let mut kept = Vec::new();
                if let Some(pipe) = pipe {
                    let _ = pipe.take(cap as u64 + 1).read_to_end(&mut kept);
                }
                if kept.len() > cap {
                    kept.truncate(cap);
                    if let Some(over) = over {
                        over.store(true, Ordering::SeqCst);
                    }
                }
                kept
            })
        };
        let stdout = take(child.stdout.take().map(|pipe| Box::new(pipe) as _), cap, Some(over.clone()));
        let stderr = take(child.stderr.take().map(|pipe| Box::new(pipe) as _), error_cap, None);
        let kill = || {
            let _ = Command::new("kill").args(["-KILL", &format!("-{group}")]).stderr(Stdio::null()).status();
        };
        let deadline = Instant::now() + timeout;
        let status = loop {
            if over.load(Ordering::SeqCst) {
                kill();
                let _ = child.wait();
                return Err(wrong(format!("{}: printed more than {} KiB", named(), cap / 1024)));
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() >= deadline => {
                    kill();
                    let _ = child.wait();
                    return Err(wrong(format!(
                        "{}: still running after {}, so it was stopped",
                        named(),
                        if timeout.as_millis() < 1000 {
                            format!("{}ms", timeout.as_millis())
                        } else {
                            format!("{}s", timeout.as_secs())
                        }
                    )));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(error) => return Err(wrong(format!("{}: {error}", named()))),
            }
        };
        // What it started and left running goes with it; the pipes close then.
        kill();
        let stdout = stdout.join().unwrap_or_default();
        let stderr = stderr.join().unwrap_or_default();
        if over.load(Ordering::SeqCst) {
            return Err(wrong(format!("{}: printed more than {} KiB", named(), cap / 1024)));
        }
        if fails && !status.success() {
            let errors = String::from_utf8_lossy(&stderr);
            let said = if errors.trim().is_empty() { String::new() } else { format!(": {}", errors.trim()) };
            return Err(wrong(format!("{}: {status}{said}", named())));
        }
        Ok(Ran { code: status.code().unwrap_or(-1), stdout, stderr })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slate::test_lang;

    /// A tree of a window with an inbox of rows.
    fn inbox() -> Tree {
        let node = |role: &str, id: Option<&str>, label: &str, children: Vec<Node>| Node {
            role: role.into(),
            id: id.map(Into::into),
            label: Some(label.into()),
            enabled: true,
            children,
            ..Node::default()
        };
        let row = |subject: &str, unread: usize| {
            let dots = (0..unread).map(|_| node("Image", Some("dot"), "unread", Vec::new())).collect();
            node(
                "Row",
                None,
                subject,
                vec![node("Label", Some("subject"), subject, Vec::new()), node("Group", Some("dots"), "", dots)],
            )
        };
        let list = node("List", Some("inbox"), "Inbox", vec![row("Lunch", 2), row("Bills", 0), row("Art", 1)]);
        let badge = Node { value: Some("3".into()), ..node("Label", Some("unread-badge"), "Unread", Vec::new()) };
        Tree { nodes: vec![node("Window", None, "Mail", vec![list, badge])] }
    }

    /// Plays a test's lines against `tree`, giving what each said.
    fn play(lines: &str, tree: &Tree) -> Result<Vec<Option<String>>, Problem> {
        play_seeded(lines, tree, 7)
    }

    fn play_seeded(lines: &str, tree: &Tree, seed: u64) -> Result<Vec<Option<String>>, Problem> {
        let file = test_lang::parse(&format!("test \"t\" {{\n{lines}\n}}\n"))
            .unwrap_or_else(|errors| panic!("{}", errors[0].pointed()));
        let mut scope = Scope::new(seed, "t", Path::new("src/main.rs"));
        let mut fetch = || Ok(tree.clone());
        let mut said = Vec::new();
        for line in &file.tests[0].lines {
            if let test_lang::Action::Value(eval) = &line.action {
                said.push(match scope.run(&eval.statement, &eval.code, &mut fetch)? {
                    Done::Shown(shown) => shown,
                    Done::Play(step, shown) => Some(format!("{} {shown}", step.describe())),
                    Done::Save { name, contents, .. } => Some(format!("{name}: {contents}")),
                });
            }
        }
        Ok(said)
    }

    #[test]
    fn indexes_lists_and_records_and_cuts_ranges() {
        let said = values(
            r#"let users = [{name: "Ann", tags: ["a", "b", "c"]}, {name: "Bo", tags: ["d"]}]
let first = users[0].name
let last = users[-1].tags[-1]
let key = users[0]["name"]
let part = users[0].tags[1..2]
let tags = users | map .tags[0]
let i = 1
let by = users[i].name"#,
        );
        assert_eq!(
            said,
            [
                "[{name: \"Ann\", tags: [\"a\", \"b\", \"c\"]}, {name: \"Bo\", tags: [\"d\"]}]",
                "\"Ann\"",
                "\"d\"",
                "\"Ann\"",
                "[\"b\", \"c\"]",
                "[\"a\", \"d\"]",
                "1",
                "\"Bo\""
            ]
        );
    }

    #[test]
    fn an_index_out_of_range_or_a_missing_key_names_what_was_there() {
        let out = problem("let xs = [1, 2]\nlet x = xs[2]");
        assert!(out.message.contains("index 2") && out.message.contains("2 items"), "{}", out.message);
        let back = problem("let xs = [1]\nlet x = xs[-2]");
        assert!(back.message.contains("index -2") && back.message.contains("1 item"), "{}", back.message);
        let key = problem("let r = {a: 1, b: 2}\nlet x = r[\"c\"]");
        assert!(key.message.contains("no c") && key.message.contains("a, b"), "{}", key.message);
        let range = problem("let xs = [1, 2]\nlet x = xs[0..2]");
        assert!(range.message.contains("index 2"), "{}", range.message);
        assert!(problem("let xs = [1, 2]\nlet x = xs[1..0]").message.contains("backwards"));
        assert!(problem("let xs = [1, 2]\nlet x = xs[0.5]").message.contains("whole"));
        assert!(problem("let n = 3\nlet x = n[0]").message.contains("can't be indexed"));
    }

    fn values(lines: &str) -> Vec<String> {
        play(lines, &inbox()).unwrap_or_else(|problem| panic!("{}", problem.message)).into_iter().flatten().collect()
    }

    fn problem(lines: &str) -> Problem {
        play(lines, &inbox()).expect_err("it should fail")
    }

    /// A tree as the Flutter server sends it: no mac_role, fractional frames.
    fn flutter_tree() -> Tree {
        serde_json::from_str(
            r##"{"nodes": [{"role": "Window", "label": "Demo", "enabled": true, "focused": false,
                "frame": {"x": 0, "y": 0, "width": 368, "height": 640}, "children": [
                {"role": "Button", "id": "go", "label": "Go", "hint": "Tap to go", "enabled": true, "focused": false,
                 "frame": {"x": 10.5, "y": 199.5, "width": 100, "height": 40}}]}]}"##,
        )
        .unwrap()
    }

    #[test]
    fn reads_a_nodes_frame() {
        let said = play(
            "let n = node(#go)\nlet f = n.frame\nlet w = n.width\nlet h = n.height\nlet x = n.x\nlet y = n.y\n\
             let c = n.center\nlet cx = n.center.x\nlet win = node(window).width\nexpect n.width == 100\n\
             expect n.y > 199\nlet ws = (find #go).width\nlet fs = find #go { w: .width, mid: .center.x }",
            &flutter_tree(),
        )
        .unwrap_or_else(|problem| panic!("{}", problem.message));
        let said: Vec<String> = said.into_iter().flatten().collect();
        assert_eq!(said[1], "{x: 10.5, y: 199.5, width: 100, height: 40}");
        assert_eq!(&said[2..6], ["100", "40", "10.5", "199.5"]);
        assert_eq!(said[6], "{x: 60.5, y: 219.5}");
        assert_eq!(&said[7..9], ["60.5", "368"]);
        assert_eq!(said[9], "[100]");
        assert_eq!(said[10], "[{w: 100, mid: 60.5}]");
        let bad = play("let n = node(#go)\nlet z = n.depth", &flutter_tree()).expect_err("no such field");
        assert!(bad.message.contains("frame, x, y, width, height, center"), "{}", bad.message);
    }

    #[test]
    fn reads_the_tree_and_does_arithmetic() {
        assert_eq!(
            values(
                "  let unread = number(#unread-badge)\n  let rows = count(row in #inbox)\n  let next = unread - 1\n  \
                 let half = rows / 2\n  let name = text(#unread-badge) + \": \" + unread\n  let badge = \
                 node(#unread-badge)\n  let id = badge.id\n  let on = badge.enabled"
            ),
            [
                "3",
                "3",
                "2",
                "1.5",
                "\"3: 3\"",
                "Label \"Unread\" (id \"unread-badge\") at 0,0",
                "\"unread-badge\"",
                "true"
            ]
        );
        values(
            "  let unread = number(#unread-badge)\n  expect number(#unread-badge) == unread\n  expect unread - 1 == 2",
        );
    }

    #[test]
    fn finds_records_with_fields_from_inside_each_match() {
        let found = values(
            "  let mail = find row in #inbox { subject: text(#subject), unread: count(#dot), label: .label }\n  let \
             open = mail | filter .unread > 0 | sort by .subject | map .subject\n  let most = mail | sort by .unread \
             desc | first\n  let subjects = mail.subject",
        );
        assert_eq!(
            found[0],
            r#"[{subject: "Lunch", unread: 2, label: "Lunch"}, {subject: "Bills", unread: 0, label: "Bills"}, {subject: "Art", unread: 1, label: "Art"}]"#
        );
        assert_eq!(found[1], r#"["Art", "Lunch"]"#);
        assert_eq!(found[2], r#"{subject: "Lunch", unread: 2, label: "Lunch"}"#);
        assert_eq!(found[3], r#"["Lunch", "Bills", "Art"]"#);
        assert_eq!(values("  let rows = find row in #inbox | count")[0], "3");
        // A field's node that isn't in the match is a failure that says so.
        let missing = problem("  let mail = find row in #inbox { badge: text(#unread-badge) }");
        assert_eq!(missing.kind, Kind::Failure);
        assert!(missing.message.contains("inside the node found"), "{}", missing.message);
    }

    #[test]
    fn pipeline_stages() {
        assert_eq!(
            values(
                r#"  let said = "  Total: 42 items  "
  let n = said | capture /(\d+)/ | as number
  let all = said | trim | lower | replace /\d+/ with "many"
  let up = ["a", "b"] | upper
  let lines = "a\n\nb\n" | lines
  let last = [3, 1, 2] | sort | last
  let no = [1, 2] | replace "1" with "one""#
            ),
            [
                r#""  Total: 42 items  ""#,
                "42",
                r#""total: many items""#,
                r#"["A", "B"]"#,
                r#"["a", "b"]"#,
                "3",
                r#"["one", "2"]"#
            ]
        );
        assert!(problem(r#"  let n = "abc" | capture /\d+/"#).message.contains("doesn't match"));
        assert!(problem(r#"  let n = "abc" | as number"#).message.contains("isn't a number"));
        assert!(problem("  let n = [] | first").message.contains("empty"));
        assert_eq!(problem("  let n = 3 | sort").kind, Kind::Error);
    }

    #[test]
    fn expect_on_stored_values() {
        values(
            r#"  let names = ["Ann", "Bo"]
  assume names contains "Bo"
  assume names not contains "Cy"
  assume names | count == 2
  assume "4" == 4
  assume 3 between 1 and 5
  assume "" + "" is empty
  assume [] is empty
  assume "Lunch" starts with "Lu"
  assume "Lunch" matches /^l/i
  expect node(#inbox).width >= 0
  assume {a: 1} == {a: 1}"#,
        );
        let missed = problem("  let unread = number(#unread-badge)\n  expect number(#unread-badge) == unread - 1");
        assert_eq!(missed.kind, Kind::Failure);
        assert_eq!(missed.message, "number(#unread-badge) == unread - 1: 3 isn't 2");
        assert_eq!((missed.expected.as_deref(), missed.actual.as_deref()), (Some("== 2"), Some("3")));
        assert!(problem("  assume [1] not contains 1").message.contains("not"));
        assert_eq!(problem("  assume 3").kind, Kind::Error);
        assert_eq!(problem(r#"  assume [1] > "a""#).kind, Kind::Error);
    }

    #[test]
    fn data_stages_work_on_records_lists_and_text() {
        let said = values(
            r#"let user = {name: "Ann", tags: ["b", "a", "b"], scores: [1.234, 2.5, 4]}
let k = user | keys
let v = user.scores | sum
let has = user | has "name"
let lacks = user | has "age"
let inlist = user.tags | has "a"
let joined = user.tags | join ", "
let parts = "a,b,c" | split ","
let once = user.tags | unique
let low = user.scores | min
let high = user.scores | max
let r = user.scores | round 1
let whole = 2.5 | round
let len = "héllo" | length
let n = user.tags | length
let flat = [[1, 2], [3], 4] | flatten
let vals = {a: 1, b: "x"} | values"#,
        );
        assert_eq!(
            said,
            [
                r#"{name: "Ann", tags: ["b", "a", "b"], scores: [1.234, 2.5, 4]}"#,
                r#"["name", "tags", "scores"]"#,
                "7.734",
                "true",
                "false",
                "true",
                "\"b, a, b\"",
                r#"["a", "b", "c"]"#,
                r#"["b", "a"]"#,
                "1.234",
                "4",
                "[1.2, 2.5, 4]",
                "3",
                "5",
                "3",
                "[1, 2, 3, 4]",
                r#"[1, "x"]"#,
            ]
        );
        assert_eq!(problem(r#"let x = "a" | keys"#).kind, Kind::Error);
        assert_eq!(problem("let x = [] | min").kind, Kind::Failure);
        assert_eq!(problem(r#"let x = ["a"] | sum"#).kind, Kind::Error);
        assert_eq!(problem(r#"let x = "a" | split """#).kind, Kind::Error);
    }

    #[test]
    fn json_null_is_a_value_of_its_own() {
        let said = values(
            r#"let data = shell json "echo '{\"a\": null, \"b\": 1}'"
let a = data.a
let joined = "x" + data.a + "y"
assume data.a == null
assume data.a is empty
assume data.b != null
assume "" != null
assume data.a != ""
assume null == null
let len = data.a | length"#,
        );
        assert_eq!(said[1], "null");
        assert_eq!(said[2], "\"xy\"");
        assert_eq!(said[3], "0");
        assert_eq!(Value::Null.show(), "null");
        assert_eq!(Value::Null.text().unwrap(), "");
        // A script's value that doesn't hold is an error: the app wasn't judged.
        let missed = problem("assume 1 == null");
        assert_eq!(missed.kind, Kind::Error);
        assert_eq!((missed.expected.as_deref(), missed.actual.as_deref()), (Some("== null"), Some("1")));
    }

    #[test]
    fn writes_values_back_as_json() {
        let value = Value::Record(vec![
            ("b".into(), Value::List(vec![Value::Number(1.), Value::Number(2.5), Value::Null])),
            ("a".into(), Value::Text("x".into())),
            ("c".into(), Value::Bool(true)),
            ("d".into(), Value::Number(f64::NAN)),
        ]);
        assert_eq!(value.to_json().to_string(), r#"{"b":[1,2.5,null],"a":"x","c":true,"d":null}"#);
        let back = from_json(serde_json::from_str(r#"{"z": null, "y": [1, "a"]}"#).unwrap());
        assert_eq!(back.to_json().to_string(), r#"{"z":null,"y":[1,"a"]}"#);
    }

    #[test]
    fn coalesce_takes_the_fallback_for_a_missing_field_or_null() {
        let said = values(
            r#"let user = {name: "Ann", nick: null, tags: []}
let a = user.nick ?? "none"
let b = user.age ?? 0
let c = user.name ?? "none"
let d = user["age"] ?? "?"
let e = user.age.deep ?? "deep"
let f = user.nick ?? user.age ?? "last"
let g = user.age ?? 1 + 1"#,
        );
        assert_eq!(&said[1..], ["\"none\"", "0", "\"Ann\"", "\"?\"", "\"deep\"", "\"last\"", "2"]);
        // Without it a missing field still fails the line.
        assert_eq!(problem("let user = {a: 1}\nlet b = user.age").kind, Kind::Error);
        // Other problems aren't hidden by it.
        assert_eq!(problem("let l = [1]\nlet b = l[5] ?? 0").kind, Kind::Error);
    }

    #[test]
    fn waits_until_a_value_holds() {
        let file =
            test_lang::parse("test \"t\" {\n  wait for count(row in #inbox) + 0 == 4 within 600ms\n}\n").unwrap();
        let test_lang::Action::Value(eval) = &file.tests[0].lines[0].action else { panic!("a value line") };
        let mut scope = Scope::new(1, "t", Path::new("t.slate"));
        let mut reads = 0;
        let mut fetch = || {
            reads += 1;
            let mut tree = inbox();
            if reads >= 3 {
                let list = &mut tree.nodes[0].children[0];
                list.children.push(list.children[0].clone());
            }
            Ok(tree)
        };
        assert!(scope.run(&eval.statement, &eval.code, &mut fetch).is_ok());
        assert_eq!(reads, 3);
        let mut fetch = || Ok(inbox());
        let missed = scope.run(&eval.statement, &eval.code, &mut fetch).err().expect("it never holds");
        assert!(missed.message.ends_with("(after 0.6s)"), "{}", missed.message);
    }

    #[test]
    fn type_and_set_play_values() {
        let said = values("  let n = number(#unread-badge)\n  type \"n=\" + n into #subject\n  set #inbox to n * 10");
        assert_eq!(said[1..], [r#"type "n=3" "n=3""#.to_owned(), r#"set "inbox" to 30 30"#.to_owned()]);
    }

    #[test]
    fn random_picks_replay_from_their_seed() {
        let lines = "  let pick = random [1, 2, 3, 4, 5, 6, 7, 8]\n  let roll = random between 1 and 6";
        let once = play_seeded(lines, &inbox(), 42).unwrap();
        assert_eq!(once, play_seeded(lines, &inbox(), 42).unwrap());
        let differs = (0..20).any(|seed| play_seeded(lines, &inbox(), seed).unwrap() != once);
        assert!(differs, "other seeds pick other values");
        for seed in 0..50 {
            let roll: f64 = play_seeded(lines, &inbox(), seed).unwrap()[1].as_ref().unwrap().parse().unwrap();
            assert!((1. ..=6.).contains(&roll) && roll.fract() == 0., "{roll}");
        }
        assert!(problem("  let x = random []").message.contains("no items"));
        assert!(problem("  let x = random between 6 and 1").message.contains("lower"));
        // A test's picks don't hang on the tests around it.
        assert_ne!(Random::for_test(1, "a").next(), Random::for_test(1, "b").next());
    }

    #[test]
    fn shell_data_as_json_csv_and_text() {
        let said = values(
            r#"  let users = shell json "printf '[{\"name\": \"Ann\", \"age\": 3}]'"
  let rows = shell csv "printf 'name,note\nAnn,\"says \"\"hi\"\", ok\"\nBo,\n'"
  let who = shell text "echo hello"
  let age = users | map .age | first"#,
        );
        // A JSON object's fields come in the order it wrote them.
        assert_eq!(said[0], r#"[{name: "Ann", age: 3}]"#);
        assert_eq!(said[1], r#"[{name: "Ann", note: "says \"hi\", ok"}, {name: "Bo", note: ""}]"#);
        assert_eq!(said[2], r#""hello""#);
        assert_eq!(said[3], "3");
        let failed = problem(r#"  let x = shell text "echo nope >&2; exit 3""#);
        assert_eq!(failed.kind, Kind::Error);
        assert!(failed.message.contains("nope"), "{}", failed.message);
        assert!(problem(r#"  let x = shell json "echo {""#).message.contains("isn't JSON"));
    }

    /// Runs `command` in the current folder with a time and output limit.
    fn run_shell(command: &str, folder: &Path, timeout: Duration, cap: usize) -> Result<String, Problem> {
        let run =
            Shell { command, folder, env: Vec::new(), input: None, timeout, cap, errors: SHELL_ERRORS, fails: true };
        Ok(String::from_utf8(run.run()?.stdout).unwrap())
    }

    #[test]
    fn shell_takes_env_input_and_a_result() {
        let last = |lines: &str| {
            let setup = "  let name = \"Ann Lee\"\n  let user = { id: 7, tags: [\"a\", \"b\"] }\n";
            values(&format!("{setup}{lines}")).pop().unwrap()
        };
        assert_eq!(last(r#"  let a = shell text "echo $WHO" env { WHO: name }"#), r#""Ann Lee""#);
        assert_eq!(last(r#"  let b = shell json "echo $U" env { U: user }"#), r#"{id: 7, tags: ["a", "b"]}"#);
        assert_eq!(last(r#"  let c = shell text "cat" input "typed in""#), r#""typed in""#);
        assert_eq!(last(r#"  let d = shell json "cat" input user timeout 5s"#), r#"{id: 7, tags: ["a", "b"]}"#);
        assert_eq!(
            last(r#"  let e = shell result "echo out; echo err >&2; exit 3""#),
            r#"{code: 3, stdout: "out\n", stderr: "err\n"}"#
        );
        assert_eq!(last("  let e = shell result \"exit 4\"\n  let f = e.code"), "4");
        assert_eq!(
            last(r#"  let g = shell result "cat" input [1, 2] env { X: 1 }"#),
            r#"{code: 0, stdout: "[1,2]", stderr: ""}"#
        );
        // A command that reads no input isn't held up by a big one.
        let big = "x".repeat(1 << 20);
        assert_eq!(
            last(&format!("  let h = shell result \"true\" input \"{big}\"")),
            r#"{code: 0, stdout: "", stderr: ""}"#
        );
        let slow = problem(r#"  let x = shell result "sleep 5" timeout 200ms"#);
        assert!(slow.message.contains("still running after 200ms"), "{}", slow.message);
        assert!(!problem(r#"  let x = shell text "exit 2""#).message.is_empty());
    }

    #[test]
    fn shell_stops_a_command_that_runs_too_long_or_prints_too_much() {
        let started = Instant::now();
        let slow = run_shell("sleep 5 & sleep 5; echo done", Path::new("."), Duration::from_millis(300), 1024)
            .expect_err("it runs too long");
        assert!(slow.message.contains("still running"), "{}", slow.message);
        assert!(started.elapsed() < Duration::from_secs(3), "its group was killed: {:?}", started.elapsed());
        let loud = run_shell("yes", Path::new("."), Duration::from_secs(10), 4096).expect_err("it prints too much");
        assert!(loud.message.contains("more than 4 KiB"), "{}", loud.message);
        // What it left running is killed with it.
        let marker = std::env::temp_dir().join(format!("slate-shell-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let left = format!("(sleep 1; touch {}) & echo ok", marker.display());
        assert_eq!(run_shell(&left, Path::new("."), Duration::from_secs(5), 1024).unwrap(), "ok\n");
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "the command's background job was killed");
    }

    #[test]
    fn values_show_in_short() {
        assert_eq!(Value::Number(3.).show(), "3");
        assert_eq!(Value::Number(-0.25).show(), "-0.25");
        let long = Value::Text("x".repeat(500)).show();
        assert!(long.ends_with('…') && long.chars().count() == SHOWN + 1);
    }

    /// A test's lines played with `now` fixed at 2026-12-15T10:20:30Z.
    fn play_at(lines: &str) -> Result<Vec<Option<String>>, Problem> {
        let file = test_lang::parse(&format!("test \"t\" {{\n{lines}\n}}\n")).unwrap();
        let mut scope = Scope::new(7, "t", Path::new("src/main.rs"));
        scope.now = clock::parse("2026-12-15T10:20:30Z").unwrap();
        let tree = inbox();
        let mut fetch = || Ok(tree.clone());
        let mut said = Vec::new();
        for line in &file.tests[0].lines {
            if let test_lang::Action::Value(eval) = &line.action {
                said.push(match scope.run(&eval.statement, &eval.code, &mut fetch)? {
                    Done::Shown(shown) => shown,
                    Done::Play(step, shown) => Some(format!("{} {shown}", step.describe())),
                    Done::Save { name, contents, .. } => Some(format!("{name}: {contents}")),
                });
            }
        }
        Ok(said)
    }

    #[test]
    fn now_is_fixed_and_said_once() {
        let said = play_at("  let a = now\n  let b = now\n  assume a == b\n  assume b + 0s == a").unwrap();
        assert_eq!(said[0].as_deref(), Some("2026-12-15T10:20:30Z"));
        assert_eq!(said[1].as_deref(), Some("2026-12-15T10:20:30Z"));
        let said = play_at("  let n = 1\n  let a = now - 2h\n  assume a < now").unwrap();
        assert_eq!(said[0].as_deref(), Some("1"));
        assert_eq!(said[1].as_deref(), Some("2026-12-15T08:20:30Z (now is 2026-12-15T10:20:30Z)"));
        assert_eq!(said[2], None, "said once, not on every line");
    }

    #[test]
    fn dates_add_subtract_format_and_compare() {
        let said = play_at(
            "  let soon = now + 3d\n  let day = soon | format \"yyyy-MM-dd\"\n  let gap = soon - now\n  \
             let since = now - date \"2026-12-14\"\n  let both = [now, soon] | format \"HH:mm\"\n  \
             assume date \"2026-01-05\" < now\n  assume date \"2026-12-15T10:20:30Z\" == now\n  \
             assume now between date \"2026-12-01\" and date \"2026-12-31\"\n  let twice = 90m * 2",
        )
        .unwrap();
        assert_eq!(said[1].as_deref(), Some(r#""2026-12-18""#));
        assert_eq!(said[2].as_deref(), Some("3d"));
        assert_eq!(said[3].as_deref(), Some("1d 10h 20m 30s"));
        assert_eq!(said[4].as_deref(), Some(r#"["10:20", "10:20"]"#));
        assert_eq!(said[8].as_deref(), Some("3h"));
    }

    #[test]
    fn dates_say_what_is_wrong() {
        let failed = |lines: &str| play_at(lines).unwrap_err().message;
        assert!(failed("  let x = date \"2026-02-30\"").contains("isn't a real date"));
        assert!(failed("  let x = now + 3").contains("add a unit"));
        assert!(failed("  let x = 5 | format \"yyyy\"").contains("format takes a date-time"));
        assert!(failed("  let x = now | format \"yyyy-MMM\"").contains("isn't a field"));
        assert!(failed("  let x = date [1]").contains("date takes text"));
    }

    #[test]
    fn dates_go_into_text() {
        let said = play_at("  let x = \"due \" + (now + 1d | format \"dd/MM\")\n  type now into #subject").unwrap();
        assert_eq!(said[0].as_deref(), Some(r#""due 16/12" (now is 2026-12-15T10:20:30Z)"#));
        assert_eq!(said[1].as_deref(), Some(r#"type "2026-12-15T10:20:30Z" 2026-12-15T10:20:30Z"#));
    }

    #[test]
    fn made_up_values_replay_from_their_seed() {
        let lines = "  let id = uuid\n  let mail = random email\n  let who = random name\n  let lorem = random text 12\n  \
                     let pin = random digits 6";
        let once = play_seeded(lines, &inbox(), 42).unwrap();
        assert_eq!(once, play_seeded(lines, &inbox(), 42).unwrap());
        assert_ne!(once, play_seeded(lines, &inbox(), 43).unwrap());
        let text = |at: usize| once[at].clone().unwrap().trim_matches('"').to_owned();
        let id = text(0);
        assert!(id.len() == 36 && id.as_bytes()[14] == b'4', "{id}");
        assert!(text(1).ends_with("@example.com"));
        assert_eq!(text(2).split(' ').count(), 2);
        assert_eq!(text(3).chars().count(), 12);
        assert!(text(4).len() == 6 && text(4).bytes().all(|b| b.is_ascii_digit()));
        // Two in a row differ.
        let two = play_seeded("  let a = uuid\n  let b = uuid\n  assume a != b", &inbox(), 1).unwrap();
        assert_ne!(two[0], two[1]);
    }

    fn play_in(folder: &Path, lines: &str) -> Result<Vec<Option<String>>, Problem> {
        play_with(folder, lines, &[])
    }

    fn play_with(folder: &Path, lines: &str, secrets: &[Vars]) -> Result<Vec<Option<String>>, Problem> {
        let file = test_lang::parse(&format!("test \"t\" {{\n{lines}\n}}\n"))
            .unwrap_or_else(|errors| panic!("{}", errors[0].pointed()));
        let mut scope = Scope::new(1, "t", &folder.join("t.slate")).hiding(secrets);
        let tree = Tree { nodes: Vec::new() };
        let mut fetch = || Ok(tree.clone());
        let mut said = Vec::new();
        for line in &file.tests[0].lines {
            if let test_lang::Action::Value(eval) = &line.action {
                said.push(match scope.run(&eval.statement, &eval.code, &mut fetch)? {
                    Done::Shown(shown) => shown,
                    Done::Play(step, shown) => Some(format!("{} {shown}", step.describe())),
                    Done::Save { name, contents, .. } => Some(format!("{name}: {contents}")),
                });
            }
        }
        Ok(said)
    }

    #[test]
    fn files_are_read_beside_the_test_as_json_csv_and_text() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("users.json"), r#"[{"name": "Ann"}, {"name": "Bo"}]"#).unwrap();
        std::fs::write(dir.path().join("users.csv"), "name,age\nAnn,3\n").unwrap();
        std::fs::write(dir.path().join("note.txt"), "hello\n").unwrap();
        let said = play_in(
            dir.path(),
            "let a = file json \"users.json\"\nlet b = file csv \"users.csv\"\nlet c = file text \"note.txt\"\n\
             assume a[1].name == \"Bo\"\nassume b[0].age == \"3\"\nassume c == \"hello\"",
        )
        .unwrap();
        assert_eq!(said[0].as_deref(), Some(r#"[{name: "Ann"}, {name: "Bo"}]"#));
        assert_eq!(said[2].as_deref(), Some(r#""hello""#));
    }

    #[test]
    fn a_file_that_is_missing_or_wrong_says_so() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bad.json"), "{").unwrap();
        std::fs::write(dir.path().join("big.txt"), vec![b'a'; (FILE_MOST + 1) as usize]).unwrap();
        let said = |lines: &str| play_in(dir.path(), lines).expect_err("a problem").message;
        assert!(said("let a = file json \"nope.json\"").contains("no such file"));
        assert!(said("let a = file json \"bad.json\"").contains("isn't JSON"));
        assert!(said("let a = file text \"big.txt\"").contains("1024 KiB"));
    }

    #[test]
    fn env_reads_the_runs_environment_with_a_default() {
        let dir = tempfile::tempdir().unwrap();
        let said = play_in(
            dir.path(),
            "let a = env(\"CARGO_PKG_NAME\")\nlet b = env(\"SLATE_NO_SUCH_VARIABLE\", \"fallback\")\n\
             let c = env(\"SLATE_NO_SUCH_VARIABLE\", 3 + 4)",
        )
        .unwrap();
        assert_eq!(said[0].as_deref(), Some("\"slate-cli\""));
        assert_eq!(said[1].as_deref(), Some("\"fallback\""));
        assert_eq!(said[2].as_deref(), Some("7"));
        let missing = play_in(dir.path(), "let a = env(\"SLATE_NO_SUCH_VARIABLE\")").expect_err("a problem");
        assert!(missing.message.contains("isn't set"), "{}", missing.message);
    }

    #[test]
    fn log_puts_the_whole_value_in_the_report() {
        let dir = tempfile::tempdir().unwrap();
        let said = play_in(dir.path(), "let a = [1, 2]\nlog a\nlog a[0] + 1").unwrap();
        assert_eq!(said[1].as_deref(), Some("[1, 2]"));
        assert_eq!(said[2].as_deref(), Some("2"));
    }

    #[test]
    fn save_writes_json_csv_and_text() {
        let dir = tempfile::tempdir().unwrap();
        let said = play_in(
            dir.path(),
            "let rows = [{name: \"Ann, A\", n: 1}, {name: \"Bo\"}]\nsave rows to \"rows.json\"\n\
             save rows to \"rows.csv\"\nsave [\"a\", \"b\"] to \"lines.txt\"",
        )
        .unwrap();
        assert!(said[1].as_deref().unwrap().starts_with("rows.json: [\n  {\n    \"name\": \"Ann, A\""));
        assert_eq!(said[2].as_deref(), Some("rows.csv: name,n\n\"Ann, A\",1\nBo,\n"));
        assert_eq!(said[3].as_deref(), Some("lines.txt: a\nb\n"));
        let wrong = play_in(dir.path(), "save {a: 1} to \"x.csv\"").expect_err("a problem");
        assert!(wrong.message.contains("list of records"), "{}", wrong.message);
    }

    #[test]
    fn save_masks_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let vars = Vars(
            [(
                "token".to_owned(),
                crate::config::Var {
                    env: "TOKEN".into(),
                    secret: true,
                    description: None,
                    value: Some(crate::config::Set { value: "hunter2".into(), from: crate::config::Source::Flag }),
                },
            )]
            .into(),
        );
        let said = play_with(dir.path(), "save {key: \"x hunter2 y\"} to \"k.json\"", &[vars]).unwrap();
        assert!(said[0].as_deref().unwrap().contains("x *** y"), "{said:?}");
        assert!(!said[0].as_deref().unwrap().contains("hunter2"));
    }

    #[test]
    fn a_node_gives_each_state_as_on_or_off() {
        let row = Node {
            role: "Row".into(),
            enabled: false,
            selected: Some(true),
            busy: Some(false),
            current: Some(true),
            ..Node::default()
        };
        let on = |name: &str| match node_field(&row, name) {
            Ok(Value::Bool(on)) => on,
            other => panic!("{name}: {other:?}"),
        };
        assert!(on("selected") && on("disabled") && on("current"));
        assert!(!on("busy") && !on("invalid") && !on("expanded") && !on("checked") && !on("focused") && !on("enabled"));
    }
}
