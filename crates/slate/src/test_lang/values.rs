//! Values in a test: what `let` names, `expect` checks, `type` types and
//! `set` sets, read from the app's tree, written inline or got from a
//! command. The runner works them out as the test plays, so a test that has
//! them plays over the app's server.
//!
//! ```text
//! let unread = number(#unread-badge)     a node's text as a number; text(...) its text
//! let rows = count(row in #inbox)        how many nodes match
//! let send = node(#send)                 the node: send.label, send.enabled, send.text, ...
//! let names = ["Ann", "Bo"]              a list; {name: "Ann", age: 3} a record
//! let mail = find row in #inbox { subject: text(#subject), unread: count(#dot) }
//!                                        a record for each match, its fields read inside it
//! let open = mail | filter .unread > 0 | sort by .subject | map .subject
//! let users = shell json "scripts/users.sh"   also csv (records from the header) and text
//! let r = shell result "exit 3" env { A: 1 } input users timeout 2m   {code, stdout, stderr}
//! let rows = file csv "fixtures/users.csv"   also json and text, from the test file's folder
//! let key = env("API_KEY", "none")       a variable of the run's environment, with a default
//! log rows | count                       into the report; save rows to "rows.json" (.csv, .txt)
//! let r = http post "${base}/users" headers { "X-Key": key } body { name: "Ann" } timeout 5s
//!                                        {status, headers, body}; also get, put, patch, delete
//! let user = random users                one of a list; random between 1 and 6
//! let due = now + 3d | format "yyyy-MM-dd"   a date-time, plus or minus a span (ms s m h d w)
//! let id = uuid                          random email, random name, random text 12, random digits 6
//! expect number(#unread-badge) == unread - 1
//! assume r.status == 200                 a script's value, where expect judges the screen's
//! expect open contains "Lunch"           ==, !=, >=, <=, >, <, between 1 and 5,
//!                                        contains, starts with, matches /re/, is empty
//! type user.name into #name              also set #volume to level
//! ```
//!
//! A pipeline's stages are `filter <condition>`, `sort` (`by <value>`,
//! `desc`), `map <value>`, `capture /re/` (its first group, or the match),
//! `as number`, `as text`, `trim`, `upper`, `lower`, `replace /re/ with
//! "x"`, `lines`, `first`, `last` and `count`; and for data `keys`, `values`,
//! `has "key"`, `join ", "`, `split ","`, `unique`, `sum`, `min`, `max`,
//! `round` (`round 2` for places), `length` and `flatten`. `null` is no
//! value, as JSON has it; `a ?? b` is `b` when `a` is a missing field or
//! null. In a stage, `it` is the item and `.name` its field; the text stages go over each item of a list.
//! Arithmetic is `+`, `-`, `*` and `/` (with spaces: `/x/` is a regex); `+`
//! joins text. A variable is known from its `let` on: a name nothing `let`
//! is an error with its column.

use regex::Regex;

use crate::tree::Target;

use super::Error;
use super::cursor::Cursor;

/// A value as written.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Text(String),
    Number(f64),
    Bool(bool),
    List(Vec<Expr>),
    Record(Vec<(String, Expr)>),
    /// A name from a `let`.
    Var(String),
    /// `it`, or the item `.name` reads in a stage or a find's fields.
    Item,
    /// `value.name`.
    Field(Box<Expr>, String),
    /// `text(sel)`, `number(sel)`, `count(sel)`, `node(sel)`: read from the
    /// tree, or in a find's fields from inside the match.
    Read(Read, Target),
    /// `find sel`: the nodes it matches; with `{ name: value, ... }` a record
    /// for each, worked out with the node as `it`.
    Find {
        node: Target,
        fields: Option<Vec<(String, Expr)>>,
    },
    /// `shell json "command"`, with `env { NAME: value }`, `input value`
    /// and `timeout 2m` after it.
    Shell {
        format: Format,
        command: String,
        /// The `env` record's fields, each a variable the command sees.
        env: Vec<(String, Expr)>,
        /// What the command reads from stdin.
        input: Option<Box<Expr>>,
        /// Its own time limit, in milliseconds (at most [`SHELL_MAX_MS`]).
        timeout: Option<i64>,
    },
    /// `random list`.
    Random(Box<Expr>),
    /// `random between low and high`, whole numbers, both ends in.
    RandomBetween(Box<Expr>, Box<Expr>),
    Math(Box<Expr>, Op, Box<Expr>),
    Negate(Box<Expr>),
    Pipe(Box<Expr>, Vec<Stage>),
    /// `value[at]`: from 0, negative from the end; or a record's key.
    Index(Box<Expr>, Box<Expr>),
    /// `value[from..to]`, both ends in.
    Slice(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `null`: no value.
    Null,
    /// `value ?? fallback`: the fallback when the value is a missing field
    /// or null.
    Coalesce(Box<Expr>, Box<Expr>),
    /// `now`: the date-time the test began, the same all through it.
    Now,
    /// `uuid`: a random version 4 id, from the run's seed.
    Uuid,
    /// `date "2026-01-05"`: a date-time read from text.
    Date(Box<Expr>),
    /// A span like `3d` or `1.5h`, in milliseconds.
    Duration(i64),
    /// `random email`, `random text 12`, ...: made-up text from the run's seed.
    Fake(Fake),
    /// `file json "path"`: a file beside the test, read as JSON, CSV or text.
    File {
        format: Format,
        path: String,
    },
    /// `env("NAME")`, or `env("NAME", default)`: a variable of the run's
    /// environment, the default when it isn't set.
    Env(String, Option<Box<Expr>>),
    /// `http get "url"`, with `headers { "Name": value }`, `body value` and
    /// `timeout 30s` after it: the reply's `{ status, headers, body }`.
    Http {
        method: Method,
        url: String,
        /// Each header's name, as written, and its value.
        headers: Vec<(String, Expr)>,
        /// What it sends: text as it is, records and lists as JSON.
        body: Option<Box<Expr>>,
        /// Its own time limit, in milliseconds (at most [`SHELL_MAX_MS`]).
        timeout: Option<i64>,
    },
}

/// Made-up text a test can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fake {
    Email,
    Name,
    /// `random text 12`: this many characters of words.
    Text(usize),
    /// `random digits 6`: this many digits, as text (it may start with 0).
    Digits(usize),
}

/// A span's units, and how many milliseconds each is.
pub const SPANS: &[(&str, i64)] =
    &[("ms", 1), ("s", 1000), ("m", 60_000), ("h", 3_600_000), ("d", 86_400_000), ("w", 604_800_000)];

/// What a read gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    Text,
    Number,
    Count,
    Node,
}

impl Read {
    pub fn name(self) -> &'static str {
        match self {
            Read::Text => "text",
            Read::Number => "number",
            Read::Count => "count",
            Read::Node => "node",
        }
    }
}

/// How a command's output reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Json,
    Csv,
    Text,
    /// `shell result`: `{ code, stdout, stderr }`; a failing exit is no error.
    Result,
}

/// The longest a `shell` command or an `http` request may be given: 10
/// minutes.
pub const SHELL_MAX_MS: i64 = 600_000;

/// An `http` request's method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    /// As HTTP has it: `GET`.
    pub fn name(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Add,
    Subtract,
    Multiply,
    Divide,
}

impl Op {
    pub fn mark(self) -> &'static str {
        match self {
            Op::Add => "+",
            Op::Subtract => "-",
            Op::Multiply => "*",
            Op::Divide => "/",
        }
    }
}

/// A regex, compared by its pattern.
#[derive(Clone, Debug)]
pub struct Pattern(pub Regex);

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_str() == other.0.as_str()
    }
}

/// One stage of a pipeline.
#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Filter(Box<Cond>),
    Sort {
        by: Option<Expr>,
        descending: bool,
    },
    Map(Expr),
    Capture(Pattern),
    AsNumber,
    AsText,
    Trim,
    Upper,
    Lower,
    /// `replace /re/ with "x"`, or `replace "a" with "b"` for the text itself.
    Replace(Pattern, Expr),
    Lines,
    First,
    Last,
    Count,
    /// A record's field names.
    Keys,
    /// A record's values.
    Values,
    /// `has "key"`: whether a record has the key, or a list the item.
    Has(Expr),
    /// `join ", "`: a list's items as one text.
    Join(Expr),
    /// `split ","`: the text's pieces.
    Split(Expr),
    Unique,
    Sum,
    Min,
    Max,
    /// `round`, or `round 2`: the places to keep.
    Round(u32),
    /// A text's characters or a list's items.
    Length,
    /// A list's lists as one list.
    Flatten,
    /// `format "yyyy-MM-dd"`: a date-time as text.
    Format(Expr),
}

/// What should hold for a value: a test, or with none, that it's true.
#[derive(Clone, Debug, PartialEq)]
pub struct Cond {
    pub left: Expr,
    pub test: Option<Test>,
    pub not: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Test {
    Compare(Compare, Expr),
    Between(Expr, Expr),
    Contains(Expr),
    StartsWith(Expr),
    Matches(Pattern),
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compare {
    Equal,
    NotEqual,
    AtLeast,
    AtMost,
    Greater,
    Less,
}

impl Compare {
    pub fn mark(self) -> &'static str {
        match self {
            Compare::Equal => "==",
            Compare::NotEqual => "!=",
            Compare::AtLeast => ">=",
            Compare::AtMost => "<=",
            Compare::Greater => ">",
            Compare::Less => "<",
        }
    }
}

/// A line the runner works out, and how it reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Eval {
    pub statement: Statement,
    /// The line's code, for reports.
    pub code: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Statement {
    /// `let name = value`.
    Let { name: String, value: Expr },
    /// `expect <condition>`, or with a timeout, `wait for <condition>`.
    Expect { cond: Cond, within: Option<u64> },
    /// `assume <condition>`: a check of a script's value, not of the app.
    Assume(Cond),
    /// `type value`: the value as text, typed into what has focus.
    Type(Expr),
    /// `set sel to value`.
    Set { node: Target, value: Expr },
    /// `log value`: into the report.
    Log(Expr),
    /// `save value to "name.json"`: a file in the run's folder; `.csv` and
    /// `.txt` too.
    Save { value: Expr, name: String },
}

/// What a `save` may be named: a file name ending in `.json`, `.csv` or `.txt`.
pub(super) const SAVE_EXTENSIONS: &[&str] = &["json", "csv", "txt"];

/// A `save`'s name as written, or why it can't name a file.
pub fn check_save_name(name: &str) -> Result<(), String> {
    let fine = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ');
    let stem = SAVE_EXTENSIONS.iter().find_map(|extension| name.strip_suffix(&format!(".{extension}")));
    match stem {
        None => Err(format!("{name:?} should end in .json, .csv or .txt, like save users to \"users.json\"")),
        Some(stem) if stem.is_empty() || stem.starts_with('.') || !stem.chars().all(fine) => {
            Err(format!("{name:?} can't name a file: use letters, digits, spaces, '-', '_' and '.', not first"))
        }
        Some(_) => Ok(()),
    }
}

/// Names that read as something else.
const RESERVED: &[&str] = &[
    "it", "true", "false", "text", "number", "count", "node", "find", "shell", "random", "null", "now", "uuid", "date",
    "file", "env", "http",
];

/// Whether a name is the language's own, so no variable can have it.
pub(super) fn reserved(name: &str) -> bool {
    RESERVED.contains(&name)
}

/// The variables a test has so far.
#[derive(Clone, Debug, Default)]
pub struct Names(Vec<String>);

impl Names {
    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|known| known == name)
    }

    pub fn add(&mut self, name: &str) {
        if !self.has(name) {
            self.0.push(name.to_owned());
        }
    }

    /// Every name, in the order they were added.
    pub fn all(&self) -> &[String] {
        &self.0
    }
}

/// Where a value is read: what names it may use.
#[derive(Clone, Copy)]
struct Place<'n> {
    names: &'n Names,
    /// In a stage or a find's fields, where `it` and `.name` mean the item.
    item: bool,
}

/// `let name = value`, after `let`.
pub(super) fn let_line(cursor: &mut Cursor, names: &mut Names) -> Result<Eval, Error> {
    let at = cursor.here();
    let name = cursor.word("a variable's name, like let unread = number(#unread-badge)")?.to_owned();
    if RESERVED.contains(&name.as_str()) {
        return Err(cursor.error_at(at, format!("{name} is the language's own; call the variable something else")));
    }
    cursor.expect_mark("=")?;
    let value = expr(cursor, Place { names, item: false });
    // Known from here even when its value has a problem, so the lines after
    // don't each say it isn't.
    names.add(&name);
    Ok(Eval { statement: Statement::Let { name, value: value? }, code: cursor.code().to_owned() })
}

/// A value, the whole of it: up to the end of the line or a word after it
/// (`into`, `within`).
pub(super) fn value(cursor: &mut Cursor, names: &Names) -> Result<Expr, Error> {
    expr(cursor, Place { names, item: false })
}

/// A condition on a value: `left`, then a test, or nothing to check it's
/// true.
pub(super) fn condition(cursor: &mut Cursor, names: &Names) -> Result<Cond, Error> {
    cond(cursor, Place { names, item: false }, true)
}

/// Whether what comes next can only be a value, not a selector: a name from
/// a `let`, a literal, or a form only values have.
pub(super) fn starts_value(cursor: &mut Cursor, names: &Names) -> bool {
    let at = cursor.here();
    let next = cursor.peek_word();
    let value = match next {
        Some(word) if names.has(word) => true,
        Some("true" | "false" | "null" | "find" | "shell" | "random" | "now" | "uuid" | "date" | "file" | "http") => {
            true
        }
        Some("env") => {
            cursor.eat("env");
            let call = cursor.eat_mark("(");
            cursor.rewind(at);
            call
        }
        Some("node") => {
            cursor.eat("node");
            let call = cursor.eat_mark("(");
            cursor.rewind(at);
            call
        }
        Some(_) => false,
        // Text in quotes is a label, and `[` starts a selector's filter.
        None => cursor.peek_number() || ["{", "(", "-"].iter().any(|mark| cursor.peek_mark(mark)),
    };
    cursor.rewind(at);
    value
}

fn expr(cursor: &mut Cursor, place: Place) -> Result<Expr, Error> {
    let value = sum(cursor, place)?;
    if !cursor.peek_mark("|") || cursor.peek_mark("||") {
        return Ok(value);
    }
    let mut stages = Vec::new();
    while cursor.eat_mark("|") {
        stages.push(stage(cursor, place)?);
    }
    Ok(Expr::Pipe(Box::new(value), stages))
}

/// Arithmetic, then `??` (the loosest of them: `a + 1 ?? 0` is `(a + 1) ?? 0`).
fn sum(cursor: &mut Cursor, place: Place) -> Result<Expr, Error> {
    let mut value = additive(cursor, place)?;
    if cursor.eat_mark("??") {
        // `a ?? b ?? c` is `a ?? (b ?? c)`: each can be missing.
        value = Expr::Coalesce(Box::new(value), Box::new(sum(cursor, place)?));
    }
    Ok(value)
}

fn additive(cursor: &mut Cursor, place: Place) -> Result<Expr, Error> {
    let mut value = product(cursor, place)?;
    loop {
        let op = if cursor.eat_mark("+") {
            Op::Add
        } else if cursor.peek_mark("->") {
            return Ok(value);
        } else if cursor.eat_mark("-") {
            Op::Subtract
        } else {
            return Ok(value);
        };
        value = Expr::Math(Box::new(value), op, Box::new(product(cursor, place)?));
    }
}

fn product(cursor: &mut Cursor, place: Place) -> Result<Expr, Error> {
    let mut value = unary(cursor, place)?;
    loop {
        let op = if cursor.eat_mark("*") {
            Op::Multiply
        } else if cursor.peek_mark("/ ") {
            cursor.eat_mark("/");
            Op::Divide
        } else {
            return Ok(value);
        };
        value = Expr::Math(Box::new(value), op, Box::new(unary(cursor, place)?));
    }
}

fn unary(cursor: &mut Cursor, place: Place) -> Result<Expr, Error> {
    if !cursor.peek_number() && cursor.eat_mark("-") {
        return Ok(Expr::Negate(Box::new(unary(cursor, place)?)));
    }
    let mut value = primary(cursor, place)?;
    // `.name` or `[at]`, straight after the value; `..` is a range's.
    loop {
        if cursor.next_is(".") && !cursor.next_is("..") {
            cursor.eat_mark(".");
            let name = cursor.word("a field's name after the .")?;
            value = Expr::Field(Box::new(value), name.to_owned());
        } else if cursor.next_is("[") {
            cursor.eat_mark("[");
            let from = sum(cursor, place)?;
            value = if cursor.eat_mark("..") {
                let to = sum(cursor, place)?;
                Expr::Slice(Box::new(value), Box::new(from), Box::new(to))
            } else {
                Expr::Index(Box::new(value), Box::new(from))
            };
            cursor.expect_mark("]")?;
        } else {
            break;
        }
    }
    Ok(value)
}

const A_VALUE: &str = "a value, like 3, \"text\", [1, 2], a variable or text(#node)";

fn primary(cursor: &mut Cursor, place: Place) -> Result<Expr, Error> {
    if cursor.peek_number() {
        let at = cursor.here();
        let number = cursor.number("a number")?;
        if let Some(scale) = cursor.unit_after(SPANS) {
            let ms = number * scale as f64;
            if !ms.is_finite() || ms.abs() > 1e15 {
                return Err(cursor.error_at(at, "that span is too long"));
            }
            return Ok(Expr::Duration(ms.round() as i64));
        }
        return Ok(Expr::Number(number));
    }
    if cursor.peek_mark("\"") {
        return Ok(Expr::Text(cursor.string("text in quotes")?));
    }
    if cursor.eat_mark("[") {
        let items = list_of(cursor, "]", |cursor| expr(cursor, place))?;
        return Ok(Expr::List(items));
    }
    if cursor.peek_mark("{") {
        return record(cursor, place);
    }
    if cursor.eat_mark("(") {
        let value = expr(cursor, place)?;
        cursor.expect_mark(")")?;
        return Ok(value);
    }
    let at = cursor.here();
    if cursor.peek_mark(".") {
        if !place.item {
            return Err(cursor.error(".name reads a field of the item in a pipeline's stage or a find's fields"));
        }
        cursor.eat_mark(".");
        let name = cursor.word("a field's name after the .")?;
        return Ok(Expr::Field(Box::new(Expr::Item), name.to_owned()));
    }
    let Some(word) = cursor.peek_word() else {
        return Err(cursor.expected(A_VALUE));
    };
    cursor.eat(word);
    match word {
        "true" => return Ok(Expr::Bool(true)),
        "false" => return Ok(Expr::Bool(false)),
        "null" => return Ok(Expr::Null),
        "it" if place.item => return Ok(Expr::Item),
        "it" => return Err(cursor.error_at(at, "it is the item, in a pipeline's stage or a find's fields")),
        "text" | "number" | "count" | "node" if cursor.eat_mark("(") => {
            let read = match word {
                "text" => Read::Text,
                "number" => Read::Number,
                "count" => Read::Count,
                _ => Read::Node,
            };
            let node = cursor.target()?;
            cursor.expect_mark(")")?;
            return Ok(Expr::Read(read, node));
        }
        "find" => {
            let node = cursor.target()?;
            let fields = if cursor.peek_mark("{") {
                let Expr::Record(fields) = record(cursor, Place { item: true, ..place })? else {
                    unreachable!("a record reads as one")
                };
                Some(fields)
            } else {
                None
            };
            return Ok(Expr::Find { node, fields });
        }
        "shell" => {
            let format_at = cursor.here();
            let format = match cursor.word("json, csv, text or result, like shell json \"scripts/users.sh\"")? {
                "json" => Format::Json,
                "csv" => Format::Csv,
                "text" => Format::Text,
                "result" => Format::Result,
                other => {
                    return Err(cursor
                        .error_at(format_at, format!("a command's output is json, csv, text or result, not {other}")));
                }
            };
            let command = cursor.string("the command in quotes, like shell json \"scripts/users.sh\"")?;
            return shell_options(cursor, place, format, command);
        }
        "file" => {
            let format_at = cursor.here();
            let format = match cursor.word("json, csv or text, like file json \"users.json\"")? {
                "json" => Format::Json,
                "csv" => Format::Csv,
                "text" => Format::Text,
                other => {
                    return Err(cursor.error_at(format_at, format!("a file is read as json, csv or text, not {other}")));
                }
            };
            let path = cursor.string("the file's path in quotes, like file json \"users.json\"")?;
            return Ok(Expr::File { format, path });
        }
        "env" if cursor.eat_mark("(") => {
            let name = cursor.string("the variable's name in quotes, like env(\"HOME\")")?;
            let default = if cursor.eat_mark(",") { Some(Box::new(expr(cursor, place)?)) } else { None };
            cursor.expect_mark(")")?;
            return Ok(Expr::Env(name, default));
        }
        "env" => return Err(cursor.expected("env(\"NAME\"), or env(\"NAME\", default)")),
        "now" => return Ok(Expr::Now),
        "uuid" => return Ok(Expr::Uuid),
        "date" => return Ok(Expr::Date(Box::new(unary(cursor, place)?))),
        "random" => {
            if let Some(fake) = fake(cursor, place)? {
                return Ok(Expr::Fake(fake));
            }
            if cursor.eat("between") {
                let low = sum(cursor, place)?;
                cursor.expect("and")?;
                let high = sum(cursor, place)?;
                return Ok(Expr::RandomBetween(Box::new(low), Box::new(high)));
            }
            return Ok(Expr::Random(Box::new(unary(cursor, place)?)));
        }
        "http" => {
            let method_at = cursor.here();
            let method = match cursor.word("get, post, put, patch or delete, like http get \"https://example.com\"")? {
                "get" => Method::Get,
                "post" => Method::Post,
                "put" => Method::Put,
                "patch" => Method::Patch,
                "delete" => Method::Delete,
                other => {
                    return Err(cursor
                        .error_at(method_at, format!("a request is get, post, put, patch or delete, not {other}")));
                }
            };
            let url_at = cursor.here();
            let url = cursor.string("the URL in quotes, like http get \"https://example.com/users\"")?;
            let filled = url.contains(super::fill::TOKEN) || url.contains("${");
            if !filled && !url.starts_with("http://") && !url.starts_with("https://") {
                return Err(cursor.error_at(url_at, format!("a URL starts with http:// or https://, not {url:?}")));
            }
            return http_options(cursor, place, method, url);
        }
        _ => {}
    }
    if place.names.has(word) {
        return Ok(Expr::Var(word.to_owned()));
    }
    let known = if place.names.0.is_empty() { "none yet".to_owned() } else { place.names.0.join(", ") };
    Err(cursor.error_at(at, format!("`{word}` isn't a variable here: let it first (this test has {known})")))
}

/// What `random` makes up, after it: `email`, `name`, `text 12` or `digits
/// 6`, unless a variable has the word's name (then `random` picks from it).
fn fake(cursor: &mut Cursor, place: Place) -> Result<Option<Fake>, Error> {
    let Some(word @ ("email" | "name" | "text" | "digits")) = cursor.peek_word() else {
        return Ok(None);
    };
    if place.names.has(word) {
        return Ok(None);
    }
    let at = cursor.here();
    cursor.eat(word);
    match word {
        "email" => return Ok(Some(Fake::Email)),
        "name" => return Ok(Some(Fake::Name)),
        // `random text(#a)` is a pick from a list.
        _ if cursor.peek_mark("(") => {
            cursor.rewind(at);
            return Ok(None);
        }
        _ => {}
    }
    let at_count = cursor.here();
    let count = cursor.count(&format!("how many, like random {word} 6"))?;
    if !(1..=FAKE_MOST).contains(&count) {
        return Err(cursor.error_at(at_count, format!("random {word} makes 1 to {FAKE_MOST}, not {count}")));
    }
    Ok(Some(if word == "text" { Fake::Text(count) } else { Fake::Digits(count) }))
}

/// The most characters `random text` or `random digits` makes.
pub const FAKE_MOST: usize = 10_000;

/// `{ name: value, ... }`.
/// What follows a `shell` command: `env { NAME: value }`, `input value` and
/// `timeout 2m`, each at most once, in any order.
fn shell_options(cursor: &mut Cursor, place: Place, format: Format, command: String) -> Result<Expr, Error> {
    let (mut env, mut input, mut timeout) = (None, None, None);
    loop {
        let at = cursor.here();
        let Some(word) = cursor.peek_word().filter(|word| matches!(*word, "env" | "input" | "timeout")) else {
            break;
        };
        cursor.eat(word);
        let twice = |cursor: &Cursor| cursor.error_at(at, format!("shell takes {word} once"));
        match word {
            "env" => {
                if env.is_some() {
                    return Err(twice(cursor));
                }
                let Expr::Record(fields) = record(cursor, place)? else { unreachable!("a record reads as one") };
                env = Some(fields);
            }
            "input" => {
                if input.is_some() {
                    return Err(twice(cursor));
                }
                input = Some(Box::new(unary(cursor, place)?));
            }
            _ => {
                if timeout.is_some() {
                    return Err(twice(cursor));
                }
                timeout = Some(time_limit(cursor)?);
            }
        }
    }
    Ok(Expr::Shell { format, command, env: env.unwrap_or_default(), input, timeout })
}

/// A command's or a request's `timeout 2m`, after `timeout`: 1ms to 10m, in
/// milliseconds.
fn time_limit(cursor: &mut Cursor) -> Result<i64, Error> {
    let number_at = cursor.here();
    let number = cursor.number("a time, like timeout 2m")?;
    let Some(scale) = cursor.unit_after(SPANS) else {
        return Err(cursor.error_at(number_at, "a timeout needs its unit, like 30s or 2m"));
    };
    let ms = number * scale as f64;
    if !(ms >= 1. && ms <= SHELL_MAX_MS as f64) {
        return Err(cursor.error_at(number_at, "a timeout is 1ms to 10m"));
    }
    Ok(ms.round() as i64)
}

/// What follows an `http` request's URL: `headers { "Name": value }`, `body
/// value` and `timeout 30s`, each at most once, in any order.
fn http_options(cursor: &mut Cursor, place: Place, method: Method, url: String) -> Result<Expr, Error> {
    let (mut headers, mut body, mut timeout) = (None, None, None);
    loop {
        let at = cursor.here();
        let Some(word) = cursor.peek_word().filter(|word| matches!(*word, "headers" | "body" | "timeout")) else {
            break;
        };
        cursor.eat(word);
        let twice = |cursor: &Cursor| cursor.error_at(at, format!("http takes {word} once"));
        match word {
            "headers" => {
                if headers.is_some() {
                    return Err(twice(cursor));
                }
                headers = Some(header_fields(cursor, place)?);
            }
            "body" => {
                if body.is_some() {
                    return Err(twice(cursor));
                }
                body = Some(Box::new(unary(cursor, place)?));
            }
            _ => {
                if timeout.is_some() {
                    return Err(twice(cursor));
                }
                timeout = Some(time_limit(cursor)?);
            }
        }
    }
    Ok(Expr::Http { method, url, headers: headers.unwrap_or_default(), body, timeout })
}

/// `{ "Content-Type": "text/plain", Accept: value }`: a header's name is a
/// word, or in quotes when it has a `-`; each once, whatever its case.
fn header_fields(cursor: &mut Cursor, place: Place) -> Result<Vec<(String, Expr)>, Error> {
    cursor.expect_mark("{")?;
    let mut seen: Vec<String> = Vec::new();
    list_of(cursor, "}", |cursor| {
        let at = cursor.here();
        let name = if cursor.peek_mark("\"") {
            cursor.string("a header's name, like { \"Content-Type\": \"text/plain\" }")?
        } else {
            cursor.word("a header's name, like { Accept: \"text/plain\" } or { \"X-Api-Key\": key }")?.to_owned()
        };
        let filled = name.contains(super::fill::TOKEN) || name.contains("${");
        if !filled && (name.is_empty() || !name.bytes().all(header_name_byte)) {
            return Err(
                cursor.error_at(at, format!("{name:?} isn't a header's name: letters, digits and - like X-Api-Key"))
            );
        }
        if seen.iter().any(|other| other.eq_ignore_ascii_case(&name)) {
            return Err(cursor.error_at(at, format!("headers has {name} twice")));
        }
        seen.push(name.clone());
        cursor.expect_mark(":")?;
        Ok((name, expr(cursor, place)?))
    })
}

/// Whether a byte may be in a header's name (RFC 9110's token).
pub fn header_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

fn record(cursor: &mut Cursor, place: Place) -> Result<Expr, Error> {
    cursor.expect_mark("{")?;
    let fields = list_of(cursor, "}", |cursor| {
        let name = cursor.word("a field's name, like { name: \"Ann\" }")?.to_owned();
        cursor.expect_mark(":")?;
        Ok((name, expr(cursor, place)?))
    })?;
    Ok(Expr::Record(fields))
}

/// Items split by commas, up to `close`; a comma may end the list.
fn list_of<T>(
    cursor: &mut Cursor,
    close: &str,
    mut item: impl FnMut(&mut Cursor) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let mut items = Vec::new();
    loop {
        if cursor.eat_mark(close) {
            return Ok(items);
        }
        items.push(item(cursor)?);
        if !cursor.eat_mark(",") {
            cursor.expect_mark(close)?;
            return Ok(items);
        }
    }
}

const STAGES: &str = "filter, sort, map, capture, as number, as text, trim, upper, lower, replace, lines, first, last, \
                      count, keys, values, has, join, split, unique, sum, min, max, round, length, flatten or format";

fn stage(cursor: &mut Cursor, place: Place) -> Result<Stage, Error> {
    let at = cursor.here();
    let word = cursor.word(&format!("a stage after |: {STAGES}"))?;
    let inner = Place { item: true, ..place };
    Ok(match word {
        "filter" => Stage::Filter(Box::new(cond(cursor, inner, false)?)),
        "sort" => {
            let by = if cursor.eat("by") { Some(sum(cursor, inner)?) } else { None };
            let descending = cursor.eat("desc");
            Stage::Sort { by, descending }
        }
        "map" => Stage::Map(sum(cursor, inner)?),
        "capture" => Stage::Capture(pattern(cursor)?),
        "as" => match cursor.word("number or text after as")? {
            "number" => Stage::AsNumber,
            "text" => Stage::AsText,
            other => return Err(cursor.error_at(at, format!("as number or as text, not as {other}"))),
        },
        "trim" => Stage::Trim,
        "upper" => Stage::Upper,
        "lower" => Stage::Lower,
        "replace" => {
            let pattern = if cursor.peek_mark("\"") {
                let text = cursor.string("the text to replace")?;
                Pattern(Regex::new(&regex::escape(&text)).expect("escaped text is a regex"))
            } else {
                pattern(cursor)?
            };
            cursor.expect("with")?;
            Stage::Replace(pattern, sum(cursor, inner)?)
        }
        "lines" => Stage::Lines,
        "first" => Stage::First,
        "last" => Stage::Last,
        "count" => Stage::Count,
        "keys" => Stage::Keys,
        "values" => Stage::Values,
        "has" => Stage::Has(sum(cursor, inner)?),
        "join" => Stage::Join(sum(cursor, inner)?),
        "split" => Stage::Split(sum(cursor, inner)?),
        "unique" => Stage::Unique,
        "sum" => Stage::Sum,
        "min" => Stage::Min,
        "max" => Stage::Max,
        "round" => {
            let places_at = cursor.here();
            if cursor.peek_number() {
                let places = cursor.number("the places to keep, like round 2")?;
                if places.fract() != 0. || !(0. ..=15.).contains(&places) {
                    return Err(cursor.error_at(places_at, "round keeps 0 to 15 whole places, like round 2"));
                }
                Stage::Round(places as u32)
            } else {
                Stage::Round(0)
            }
        }
        "length" => Stage::Length,
        "flatten" => Stage::Flatten,
        "format" => Stage::Format(sum(cursor, inner)?),
        other => return Err(cursor.error_at(at, format!("`{other}` isn't a stage: {STAGES}"))),
    })
}

fn pattern(cursor: &mut Cursor) -> Result<Pattern, Error> {
    let at = cursor.here();
    let pattern = cursor.regex("a regex, like /(\\d+) unread/")?;
    Regex::new(&pattern)
        .map(Pattern)
        .map_err(|error| cursor.error_at(at, format!("/{pattern}/ isn't a regex: {error}")))
}

/// A condition. At the top of a line its sides may be pipelines; in a
/// filter they stop at the next `|`, which starts the next stage.
fn cond(cursor: &mut Cursor, place: Place, top: bool) -> Result<Cond, Error> {
    let side = |cursor: &mut Cursor| if top { expr(cursor, place) } else { sum(cursor, place) };
    let left = side(cursor)?;
    let compare = [
        ("==", Compare::Equal),
        ("!=", Compare::NotEqual),
        (">=", Compare::AtLeast),
        ("<=", Compare::AtMost),
        (">", Compare::Greater),
        ("<", Compare::Less),
    ]
    .into_iter()
    .find(|(mark, _)| cursor.eat_mark(mark));
    if let Some((_, compare)) = compare {
        return Ok(Cond { left, test: Some(Test::Compare(compare, side(cursor)?)), not: false });
    }
    if cursor.eat("between") {
        let low = sum(cursor, place)?;
        cursor.expect("and")?;
        let high = sum(cursor, place)?;
        return Ok(Cond { left, test: Some(Test::Between(low, high)), not: false });
    }
    if cursor.eat("is") {
        let not = cursor.eat("not");
        cursor.expect("empty")?;
        return Ok(Cond { left, test: Some(Test::Empty), not });
    }
    let not = cursor.eat("not");
    let test = match cursor.peek_word() {
        Some("contains") => {
            cursor.eat("contains");
            Test::Contains(side(cursor)?)
        }
        Some("starts") => {
            cursor.eat("starts");
            cursor.expect("with")?;
            Test::StartsWith(side(cursor)?)
        }
        Some("matches") => {
            cursor.eat("matches");
            Test::Matches(pattern(cursor)?)
        }
        _ if not => return Err(cursor.expected("contains, starts with or matches after not")),
        _ => return Ok(Cond { left, test: None, not: false }),
    };
    Ok(Cond { left, test: Some(test), not })
}

impl Expr {
    /// Whether working it out reads the app's tree.
    pub fn reads_tree(&self) -> bool {
        match self {
            Expr::Text(_)
            | Expr::Number(_)
            | Expr::Bool(_)
            | Expr::Null
            | Expr::Var(_)
            | Expr::Item
            | Expr::Now
            | Expr::Uuid
            | Expr::Duration(_)
            | Expr::Fake(_) => false,
            Expr::Read(..) | Expr::Find { .. } => true,
            Expr::Shell { env, input, .. } => {
                env.iter().any(|(_, value)| value.reads_tree()) || input.as_deref().is_some_and(Expr::reads_tree)
            }
            Expr::List(items) => items.iter().any(Expr::reads_tree),
            Expr::Record(fields) => fields.iter().any(|(_, value)| value.reads_tree()),
            Expr::Field(value, _) | Expr::Random(value) | Expr::Negate(value) | Expr::Date(value) => value.reads_tree(),
            Expr::Index(value, at) => value.reads_tree() || at.reads_tree(),
            Expr::Slice(value, from, to) => value.reads_tree() || from.reads_tree() || to.reads_tree(),
            Expr::RandomBetween(low, high) | Expr::Math(low, _, high) | Expr::Coalesce(low, high) => {
                low.reads_tree() || high.reads_tree()
            }
            Expr::Pipe(value, stages) => value.reads_tree() || stages.iter().any(Stage::reads_tree),
            Expr::File { .. } => false,
            Expr::Env(_, default) => default.as_deref().is_some_and(Expr::reads_tree),
            Expr::Http { headers, body, .. } => {
                headers.iter().any(|(_, value)| value.reads_tree()) || body.as_deref().is_some_and(Expr::reads_tree)
            }
        }
    }
}

impl Stage {
    fn reads_tree(&self) -> bool {
        match self {
            Stage::Filter(cond) => cond.reads_tree(),
            Stage::Sort { by: Some(value), .. }
            | Stage::Map(value)
            | Stage::Replace(_, value)
            | Stage::Format(value) => value.reads_tree(),
            Stage::Has(value) | Stage::Join(value) | Stage::Split(value) => value.reads_tree(),
            _ => false,
        }
    }
}

impl Cond {
    /// Whether it says anything a check on a node can't: a variable, a
    /// value written out, arithmetic, a pipeline, a find. A line that only
    /// reads like a node check and has a problem as one shows that problem.
    pub(super) fn uses_values(&self) -> bool {
        let simple = |value: &Expr| matches!(value, Expr::Text(_) | Expr::Number(_));
        let left = matches!(self.left, Expr::Read(Read::Text | Read::Number | Read::Count, _));
        let right = match &self.test {
            Some(Test::Compare(_, value) | Test::Contains(value) | Test::StartsWith(value)) => simple(value),
            Some(Test::Between(low, high)) => simple(low) && simple(high),
            Some(Test::Matches(_) | Test::Empty) => true,
            None => false,
        };
        !(left && right)
    }

    pub fn reads_tree(&self) -> bool {
        self.left.reads_tree()
            || match &self.test {
                Some(Test::Compare(_, value) | Test::Contains(value) | Test::StartsWith(value)) => value.reads_tree(),
                Some(Test::Between(low, high)) => low.reads_tree() || high.reads_tree(),
                Some(Test::Matches(_) | Test::Empty) | None => false,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Names {
        Names(list.iter().map(|name| (*name).to_owned()).collect())
    }

    fn read(text: &str, known: &[&str]) -> Result<Expr, Error> {
        let mut cursor = Cursor::new(1, text);
        let value = value(&mut cursor, &names(known))?;
        cursor.end()?;
        Ok(value)
    }

    fn var(name: &str) -> Box<Expr> {
        Box::new(Expr::Var(name.into()))
    }

    #[test]
    fn reads_now_spans_dates_ids_and_made_up_text() {
        assert_eq!(read("now", &[]).unwrap(), Expr::Now);
        assert_eq!(read("uuid", &[]).unwrap(), Expr::Uuid);
        assert_eq!(
            read("now + 3d", &[]).unwrap(),
            Expr::Math(Box::new(Expr::Now), Op::Add, Box::new(Expr::Duration(259_200_000)))
        );
        assert_eq!(read("1.5h", &[]).unwrap(), Expr::Duration(5_400_000));
        assert_eq!(read("500ms", &[]).unwrap(), Expr::Duration(500));
        assert_eq!(read("2w", &[]).unwrap(), Expr::Duration(1_209_600_000));
        assert_eq!(read("date \"2026-01-05\"", &[]).unwrap(), Expr::Date(Box::new(Expr::Text("2026-01-05".into()))));
        let Expr::Pipe(_, stages) = read("now | format \"yyyy-MM-dd\"", &[]).unwrap() else { panic!("a pipe") };
        assert_eq!(stages, [Stage::Format(Expr::Text("yyyy-MM-dd".into()))]);
        assert_eq!(read("random email", &[]).unwrap(), Expr::Fake(Fake::Email));
        assert_eq!(read("random name", &[]).unwrap(), Expr::Fake(Fake::Name));
        assert_eq!(read("random text 12", &[]).unwrap(), Expr::Fake(Fake::Text(12)));
        assert_eq!(read("random digits 6", &[]).unwrap(), Expr::Fake(Fake::Digits(6)));
        assert!(!read("now + 1h", &[]).unwrap().reads_tree());
        // A list called name is still a list to pick from.
        assert_eq!(read("random name", &["name"]).unwrap(), Expr::Random(var("name")));
        // A range's dots aren't a span.
        assert!(read("[1, 2, 3][1..2]", &[]).is_ok());
    }

    #[test]
    fn made_up_text_needs_a_sensible_length() {
        assert!(read("random text", &[]).is_err());
        assert!(read("random digits 0", &[]).unwrap_err().message.contains("1 to 10000"));
        assert!(read("random text 20000", &[]).is_err());
        assert!(read("3x", &[]).is_err());
    }

    #[test]
    fn now_uuid_and_date_are_the_languages_own() {
        for word in ["now", "uuid", "date"] {
            assert!(reserved(word), "{word}");
        }
    }

    #[test]
    fn reads_indexes_chains_and_ranges() {
        let at = |value: Expr, index: Expr| Expr::Index(Box::new(value), Box::new(index));
        assert_eq!(read("users[0]", &["users"]).unwrap(), at(Expr::Var("users".into()), Expr::Number(0.)));
        assert_eq!(read("users[-1]", &["users"]).unwrap(), at(Expr::Var("users".into()), Expr::Number(-1.)));
        assert_eq!(
            read(r#"user["first name"]"#, &["user"]).unwrap(),
            at(Expr::Var("user".into()), Expr::Text("first name".into()))
        );
        assert_eq!(
            read("data.items[0].tags[-1]", &["data"]).unwrap(),
            at(
                Expr::Field(Box::new(at(Expr::Field(var("data"), "items".into()), Expr::Number(0.))), "tags".into()),
                Expr::Number(-1.)
            )
        );
        assert_eq!(
            read("users[1..3]", &["users"]).unwrap(),
            Expr::Slice(var("users"), Box::new(Expr::Number(1.)), Box::new(Expr::Number(3.)))
        );
        assert_eq!(read("users[i + 1]", &["users", "i"]).unwrap().reads_tree(), false);
        assert!(read("users[1", &["users"]).is_err());
        // A space before the `[` isn't an index.
        assert!(read("users [0]", &["users"]).is_err());
    }

    #[test]
    fn reads_literals_lists_records_and_arithmetic() {
        assert_eq!(read("3", &[]).unwrap(), Expr::Number(3.));
        assert_eq!(
            read(r#"["a", 2, true,]"#, &[]).unwrap(),
            Expr::List(vec![Expr::Text("a".into()), Expr::Number(2.), Expr::Bool(true)])
        );
        assert_eq!(
            read(r#"{name: "Ann", age: 3}"#, &[]).unwrap(),
            Expr::Record(vec![("name".into(), Expr::Text("Ann".into())), ("age".into(), Expr::Number(3.))])
        );
        assert_eq!(
            read("unread - 1 * 2", &["unread"]).unwrap(),
            Expr::Math(
                var("unread"),
                Op::Subtract,
                Box::new(Expr::Math(Box::new(Expr::Number(1.)), Op::Multiply, Box::new(Expr::Number(2.))))
            )
        );
        assert_eq!(
            read("total / 2", &["total"]).unwrap(),
            Expr::Math(var("total"), Op::Divide, Box::new(Expr::Number(2.)))
        );
        assert_eq!(read("-n", &["n"]).unwrap(), Expr::Negate(var("n")));
        assert_eq!(read("-2", &[]).unwrap(), Expr::Number(-2.));
        assert_eq!(read("user.name", &["user"]).unwrap(), Expr::Field(var("user"), "name".into()));
    }

    #[test]
    fn reads_the_tree_with_finds_and_their_fields() {
        assert_eq!(read("number(#badge)", &[]).unwrap(), Expr::Read(Read::Number, Target::Id("badge".into())));
        let Expr::Find { node, fields: Some(fields) } =
            read("find row in #inbox { subject: text(#subject), unread: count(#dot), label: .label }", &[]).unwrap()
        else {
            panic!("a find with fields")
        };
        assert!(matches!(node, Target::Select(_)));
        assert_eq!(fields[0], ("subject".into(), Expr::Read(Read::Text, Target::Id("subject".into()))));
        assert_eq!(fields[2], ("label".into(), Expr::Field(Box::new(Expr::Item), "label".into())));
        assert!(read("find row in #inbox", &[]).unwrap().reads_tree());
        assert!(!read("[1, 2]", &[]).unwrap().reads_tree());
    }

    #[test]
    fn reads_pipelines_and_their_stages() {
        let Expr::Pipe(from, stages) = read(
            r#"mail | filter .unread > 0 | sort by .subject desc | map .subject | capture /(\d+)/ | as number | trim | upper | lower | replace "a" with "b" | lines | first | last | count"#,
            &["mail"],
        )
        .unwrap() else {
            panic!("a pipeline")
        };
        assert_eq!(*from, Expr::Var("mail".into()));
        assert_eq!(stages.len(), 13);
        assert_eq!(
            stages[0],
            Stage::Filter(Box::new(Cond {
                left: Expr::Field(Box::new(Expr::Item), "unread".into()),
                test: Some(Test::Compare(Compare::Greater, Expr::Number(0.))),
                not: false,
            }))
        );
        assert_eq!(
            stages[1],
            Stage::Sort { by: Some(Expr::Field(Box::new(Expr::Item), "subject".into())), descending: true }
        );
        assert_eq!(stages[4], Stage::AsNumber);
    }

    #[test]
    fn reads_the_data_stages_null_and_coalesce() {
        let Expr::Pipe(_, stages) = read(
            r#"user | keys | values | has "a" | join ", " | split "," | unique | sum | min | max | round | round 2 | length | flatten"#,
            &["user"],
        )
        .unwrap() else {
            panic!("a pipeline")
        };
        assert_eq!(stages.len(), 13);
        assert_eq!(stages[2], Stage::Has(Expr::Text("a".into())));
        assert_eq!(stages[3], Stage::Join(Expr::Text(", ".into())));
        assert_eq!(stages[9], Stage::Round(0));
        assert_eq!(stages[10], Stage::Round(2));
        assert_eq!(read("null", &[]).unwrap(), Expr::Null);
        assert_eq!(
            read("user.nick ?? \"none\"", &["user"]).unwrap(),
            Expr::Coalesce(Box::new(Expr::Field(var("user"), "nick".into())), Box::new(Expr::Text("none".into())))
        );
        // `??` is looser than arithmetic and tighter than a pipe.
        let Expr::Pipe(from, _) = read("a ?? b + 1 | count", &["a", "b"]).unwrap() else { panic!("a pipeline") };
        assert!(matches!(*from, Expr::Coalesce(_, right) if matches!(*right, Expr::Math(..))));
        assert!(read("a ??", &["a"]).is_err());
        assert!(read("a | round 1.5", &["a"]).is_err());
        assert!(read("a | round 20", &["a"]).is_err());
        let error = let_line(&mut Cursor::new(1, "null = 3"), &mut Names::default()).unwrap_err();
        assert!(error.message.contains("the language's own"), "{}", error.message);
    }

    #[test]
    fn reads_shell_options_in_any_order_and_points_at_a_wrong_one() {
        let Expr::Shell { format, env, input, timeout, .. } =
            read(r#"shell result "x" timeout 2m input user env { A: 1, B: "b" }"#, &["user"]).unwrap()
        else {
            panic!("a shell");
        };
        assert_eq!((format, env.len(), input.is_some(), timeout), (Format::Result, 2, true, Some(120_000)));
        assert!(read(r#"shell text "x" timeout 11m"#, &[]).unwrap_err().message.contains("10m"));
        assert!(read(r#"shell text "x" timeout 5"#, &[]).unwrap_err().message.contains("unit"));
        assert!(read(r#"shell text "x" env { A: 1 } env { B: 2 }"#, &[]).unwrap_err().message.contains("once"));
    }

    #[test]
    fn reads_shell_data_and_random_picks() {
        assert_eq!(
            read(r#"shell csv "cat users.csv""#, &[]).unwrap(),
            Expr::Shell {
                format: Format::Csv,
                command: "cat users.csv".into(),
                env: Vec::new(),
                input: None,
                timeout: None
            }
        );
        assert_eq!(read("random users", &["users"]).unwrap(), Expr::Random(var("users")));
        assert_eq!(
            read("random between 1 and 6", &[]).unwrap(),
            Expr::RandomBetween(Box::new(Expr::Number(1.)), Box::new(Expr::Number(6.)))
        );
    }

    #[test]
    fn problems_point_at_their_column() {
        let error = read("unread - 1", &[]).unwrap_err();
        assert_eq!(error.column, 1);
        assert!(error.message.contains("`unread` isn't a variable here"), "{}", error.message);
        let error = read("users | wiggle", &["users"]).unwrap_err();
        assert_eq!(error.column, 9);
        assert!(error.message.contains("isn't a stage"), "{}", error.message);
        let error = read("shell yaml \"x\"", &[]).unwrap_err();
        assert_eq!(error.column, 7);
        let error = read("it", &[]).unwrap_err();
        assert!(error.message.contains("pipeline"), "{}", error.message);
        let error = read(".name", &[]).unwrap_err();
        assert!(error.message.contains("field of the item"), "{}", error.message);
        let error = read("users | capture /(/", &["users"]).unwrap_err();
        assert!(error.message.contains("isn't a regex"), "{}", error.message);
    }

    #[test]
    fn reads_conditions() {
        let read_cond = |text: &str| {
            let mut cursor = Cursor::new(1, text);
            let cond = condition(&mut cursor, &names(&["n", "names"]))?;
            cursor.end()?;
            Ok::<_, Error>(cond)
        };
        let cond = read_cond("number(#badge) == n - 1").unwrap();
        assert_eq!(cond.left, Expr::Read(Read::Number, Target::Id("badge".into())));
        assert_eq!(
            cond.test,
            Some(Test::Compare(Compare::Equal, Expr::Math(var("n"), Op::Subtract, Box::new(Expr::Number(1.)))))
        );
        let cond = read_cond("names not contains \"Bo\"").unwrap();
        assert!(cond.not);
        assert_eq!(cond.test, Some(Test::Contains(Expr::Text("Bo".into()))));
        assert_eq!(
            read_cond("n between 1 and n + 2").unwrap().test.map(|test| matches!(test, Test::Between(..))),
            Some(true)
        );
        assert_eq!(read_cond("names is not empty").unwrap().test, Some(Test::Empty));
        assert_eq!(
            read_cond("names | count == 2").unwrap().test,
            Some(Test::Compare(Compare::Equal, Expr::Number(2.)))
        );
        assert!(read_cond("n not").is_err());
    }

    #[test]
    fn a_let_names_its_variable_from_then_on() {
        let mut known = Names::default();
        let mut cursor = Cursor::new(1, "let unread = number(#badge) // the badge");
        cursor.expect("let").unwrap();
        let eval = let_line(&mut cursor, &mut known).unwrap();
        assert_eq!(eval.code, "let unread = number(#badge)");
        assert!(known.has("unread"));
        let error = let_line(&mut Cursor::new(1, "count = 3"), &mut known).unwrap_err();
        assert!(error.message.contains("the language's own"), "{}", error.message);
        let error = let_line(&mut Cursor::new(1, "x = x + 1"), &mut known).unwrap_err();
        assert!(error.message.contains("`x` isn't a variable"), "{}", error.message);
        assert!(known.has("x"), "a let with a problem still names its variable");
    }

    #[test]
    fn values_start_with_a_variable_or_a_literal() {
        let known = names(&["unread"]);
        let starts = |text: &str| starts_value(&mut Cursor::new(1, text), &known);
        assert!(starts("unread == 3"));
        assert!(!starts("[1, 2] contains 1"), "a selector can start with a filter");
        assert!(starts("node(#send).enabled"));
        assert!(!starts("\"Send\""));
        assert!(!starts("#send is enabled"));
        assert!(!starts("button \"Send\""));
        assert!(!starts("text(#a) == \"x\""));
        assert!(!starts("node \"x\""));
    }

    #[test]
    fn reads_files_and_env() {
        assert_eq!(
            read("file json \"users.json\"", &[]).unwrap(),
            Expr::File { format: Format::Json, path: "users.json".into() }
        );
        assert_eq!(
            read("file csv \"a/b.csv\" | count", &[]).unwrap(),
            Expr::Pipe(Box::new(Expr::File { format: Format::Csv, path: "a/b.csv".into() }), vec![Stage::Count])
        );
        assert_eq!(read("env(\"HOME\")", &[]).unwrap(), Expr::Env("HOME".into(), None));
        assert_eq!(
            read("env(\"PORT\", 80)", &[]).unwrap(),
            Expr::Env("PORT".into(), Some(Box::new(Expr::Number(80.))))
        );
        let error = read("file result \"a\"", &[]).unwrap_err();
        assert!(error.message.contains("json, csv or text"), "{}", error.message);
        let error = read("file json users", &["users"]).unwrap_err();
        assert!(error.message.contains("path in quotes"), "{}", error.message);
        assert!(read("env", &[]).unwrap_err().message.contains("env(\"NAME\")"));
        assert!(read("env(HOME)", &[]).is_err());
    }

    #[test]
    fn a_saved_files_name_ends_in_json_csv_or_txt() {
        for name in ["a.json", "my file.csv", "x-1_2.txt"] {
            assert!(check_save_name(name).is_ok(), "{name}");
        }
        for name in ["a", "a.png", ".json", ".hidden.json", "dir/a.json", "a:b.json"] {
            assert!(check_save_name(name).is_err(), "{name}");
        }
    }

    #[test]
    fn reads_http_requests_and_their_options_in_any_order() {
        let Expr::Http { method, url, headers, body, timeout } = read(
            r#"http post "https://api.test/users" timeout 5s body user headers { "X-Api-Key": key, Accept: "*/*" }"#,
            &["user", "key"],
        )
        .unwrap() else {
            panic!("a request");
        };
        assert_eq!((method, url.as_str(), timeout), (Method::Post, "https://api.test/users", Some(5000)));
        assert_eq!(headers.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["X-Api-Key", "Accept"]);
        assert_eq!(body, Some(var("user")));
        for (word, method) in
            [("get", Method::Get), ("put", Method::Put), ("patch", Method::Patch), ("delete", Method::Delete)]
        {
            let Expr::Http { method: read_as, .. } = read(&format!("http {word} \"http://x\""), &[]).unwrap() else {
                panic!("a request");
            };
            assert_eq!(read_as, method);
        }
        // A request is a value: its fields, a pipeline.
        assert!(matches!(read(r#"http get "http://x" | count"#, &[]).unwrap(), Expr::Pipe(..)));
    }

    #[test]
    fn a_wrong_http_request_says_what_is_wrong() {
        let wrong = |text: &str| read(text, &["key"]).unwrap_err().message;
        assert!(wrong(r#"http fetch "http://x""#).contains("get, post, put, patch or delete, not fetch"));
        assert!(wrong(r#"http get "api.test/x""#).contains("starts with http:// or https://"));
        assert!(wrong("http get").contains("URL in quotes"));
        assert!(wrong(r#"http get "http://x" body 1 body 2"#).contains("http takes body once"));
        assert!(wrong(r#"http get "http://x" timeout 11m"#).contains("10m"));
        assert!(wrong(r#"http get "http://x" timeout 5"#).contains("unit"));
        assert!(wrong(r#"http get "http://x" headers { "a b": key }"#).contains("isn't a header's name"));
        assert!(wrong(r#"http get "http://x" headers { Accept: key, "accept": key }"#).contains("twice"));
        // A URL with a run variable left in it is read as it is.
        assert!(read(r#"http get "${base}/x""#, &[]).is_ok());
        assert!(reserved("http"));
    }
}
