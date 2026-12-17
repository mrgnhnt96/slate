//! Values in text: `${name}` in a string, a selector or a shell command.
//!
//! ```text
//! type "Hi ${user.name}"                 into text as it is
//! tap #row-${n}                          into a selector: bare, a name or number
//! tap [id="${id}"]                       in a selector's quotes, any text
//! shot "${test.name} end"                into a name: other than letters, digits,
//!                                        - _ . and space becomes -
//! let out = shell text "echo ${name}"    into a command, quoted for sh
//! let r = http get "${base}/u/${id}"     into a URL: before its path as it is,
//!                                        in its path or query percent-encoded
//! $$                                     a $
//! ```
//!
//! Run variables (`--var`, slate.toml) are filled into the file's text before
//! it's read. A `${…}` left names a value of the test's: a `let`, a loop's
//! variable, a function's parameter or a hook's `test`. It holds a name and
//! its fields and indexes (`${u}`, `${u.name}`, `${users[0].id}`,
//! `${users[i]}`), nothing worked out: that's a `let` first. A name the
//! lines before don't have is a problem in the file.
//!
//! Reading, each `${…}` is swapped for a token the line reads fine with, and
//! the line's action keeps it ([`Fill`]). Playing, the runner works out each
//! value and [`Values`] puts it where the token is, the way the place says.

use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::check::Check;
use crate::select::Selector;
use crate::steps::Step;
use crate::tree::{Query, Target};

use super::values::{Cond, Eval, Expr, Stage, Statement, Test};
use super::{Action, Ask, Block, Call, Error, Flow, Guard, Over, Return, statement};

/// What a token starts with: letters, so a selector reads it as part of an id
/// or a word, and quoted text as text.
pub(super) const TOKEN: &str = "slatehole";

/// A line's action with `${…}` in it, and the values that go there.
#[derive(Clone, Debug, PartialEq)]
pub struct Fill {
    pub holes: Vec<Hole>,
    pub action: Box<Action>,
}

/// One `${…}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Hole {
    /// What stands where it was, in the action.
    pub token: String,
    /// The value: a name, its fields and indexes. A run variable left as it
    /// was (a file read without its variables) is its text, `${name}`.
    pub path: Expr,
    /// As written between `${` and `}`.
    pub code: String,
}

impl Hole {
    /// `${code}`, as written.
    pub fn written(&self) -> String {
        format!("${{{}}}", self.code)
    }
}

/// The run variables a file may name: they're filled in before it's read,
/// and no `let`, loop variable or parameter may take their names.
#[derive(Clone, Debug, PartialEq)]
pub enum RunVars {
    /// These, and no others.
    Known(Vec<String>),
    /// The file is read without its variables: any name the test doesn't
    /// have may be one.
    Any,
}

impl Default for RunVars {
    fn default() -> Self {
        RunVars::Known(Vec::new())
    }
}

impl RunVars {
    /// Whether a `${name}` the test doesn't have may be a run variable.
    pub fn may_be(&self, name: &str) -> bool {
        match self {
            RunVars::Known(names) => names.iter().any(|known| known == name),
            RunVars::Any => true,
        }
    }

    /// Whether `name` is surely a run variable, so a variable can't have it.
    pub fn has(&self, name: &str) -> bool {
        matches!(self, RunVars::Known(names) if names.iter().any(|known| known == name))
    }
}

/// A `${…}` on a line as read.
#[derive(Clone, Debug)]
struct Placed {
    hole: Hole,
    /// Where `$` is, a byte offset in the line as written.
    at: usize,
    /// The names it reads: its own and its indexes'.
    names: Vec<String>,
    /// Inside a regex, where only a run variable may go.
    in_regex: bool,
}

/// What a line's text was swapped for: `old_len` bytes at `old` in the line
/// as written are `new_len` at `new` in the line as read.
#[derive(Clone, Copy, Debug)]
struct Span {
    new: usize,
    new_len: usize,
    old: usize,
    old_len: usize,
}

/// A line that had `${…}` or `$$` in it.
#[derive(Debug)]
struct Spot {
    written: String,
    spans: Vec<Span>,
    holes: Vec<Placed>,
    taken: bool,
}

/// A file's text with its `${…}` swapped for tokens and `$$` for `$`, and
/// what each line had.
#[derive(Debug, Default)]
pub(super) struct Lifted {
    pub text: String,
    spots: BTreeMap<usize, Spot>,
    run: RunVars,
    /// Problems with the `${…}` lines took, at the text as written.
    pub found: Vec<Error>,
}

/// Swaps a file's `${…}` for tokens and its `$$` for `$`, line by line. A
/// `${…}` that doesn't read is a problem at its column.
pub(super) fn lift(text: &str, run: RunVars) -> (Lifted, Vec<Error>) {
    let mut lifted = Lifted { text: String::with_capacity(text.len()), spots: BTreeMap::new(), run, found: Vec::new() };
    let mut errors = Vec::new();
    let mut count = 0;
    for (index, line) in text.lines().enumerate() {
        if !line.contains('$') {
            lifted.text.push_str(line);
            lifted.text.push('\n');
            continue;
        }
        let (read, spot) = lift_line(index + 1, line, &mut count, &mut errors);
        lifted.text.push_str(&read);
        lifted.text.push('\n');
        if !spot.spans.is_empty() {
            lifted.spots.insert(index + 1, spot);
        }
    }
    (lifted, errors)
}

/// Where the scan is in a line.
#[derive(Clone, Copy, PartialEq)]
enum In {
    Code,
    Quote,
    Regex,
}

fn lift_line(number: usize, line: &str, count: &mut usize, errors: &mut Vec<Error>) -> (String, Spot) {
    let mut out = String::with_capacity(line.len());
    let mut spot = Spot { written: line.to_owned(), spans: Vec::new(), holes: Vec::new(), taken: false };
    let error = |at: usize, message: String| Error {
        line: number,
        column: line[..at].chars().count() + 1,
        message,
        source: line.to_owned(),
    };
    let mut state = In::Code;
    let mut at = 0;
    while at < line.len() {
        let rest = &line[at..];
        if state == In::Code && rest.starts_with("//") {
            out.push_str(rest);
            break;
        }
        if rest.starts_with("$$") {
            spot.spans.push(Span { new: out.len(), new_len: 1, old: at, old_len: 2 });
            out.push('$');
            at += 2;
            continue;
        }
        if let Some(inner) = rest.strip_prefix("${") {
            let Some(end) = inner.find('}') else {
                errors.push(error(at, "this ${ has no closing }: a value goes in as ${name}, and $$ is a $".into()));
                out.push_str(rest);
                break;
            };
            let code = &inner[..end];
            let read = if state == In::Quote { code.replace("\\\"", "\"").replace("\\\\", "\\") } else { code.into() };
            match path(&read) {
                Ok((path, names)) => {
                    let token = format!("{TOKEN}{count}z");
                    *count += 1;
                    spot.spans.push(Span { new: out.len(), new_len: token.len(), old: at, old_len: end + 3 });
                    out.push_str(&token);
                    let hole = Hole { token, path, code: code.to_owned() };
                    spot.holes.push(Placed { hole, at, names, in_regex: state == In::Regex });
                }
                Err(message) => {
                    errors.push(error(at, format!("${{{code}}}: {message}")));
                    out.push_str(&rest[..end + 3]);
                }
            }
            at += end + 3;
            continue;
        }
        let c = rest.chars().next().unwrap_or_default();
        let next = rest[c.len_utf8()..].chars().next();
        match (state, c) {
            (In::Code, '"') => state = In::Quote,
            // As `code_end` reads it: `a / b` divides, `/re/` is a regex.
            (In::Code, '/') if !next.is_some_and(char::is_whitespace) => state = In::Regex,
            (In::Quote | In::Regex, '\\') => {
                out.push(c);
                at += 1;
                if let Some(escaped) = next {
                    out.push(escaped);
                    at += escaped.len_utf8();
                }
                continue;
            }
            (In::Quote, '"') | (In::Regex, '/') => state = In::Code,
            _ => {}
        }
        out.push(c);
        at += c.len_utf8();
    }
    (out, spot)
}

/// What a `${…}` holds: a name, then `.field`, `[index]` or `[from..to]`,
/// an index a whole number, quoted text or a name. Gives the names it reads.
fn path(code: &str) -> Result<(Expr, Vec<String>), String> {
    const SAYS: &str = "${…} holds a name and its fields or indexes, like ${user.name} or ${users[0]}; \
                        work anything else out with let first";
    let code = code.trim();
    let mut rest = code;
    let mut names = Vec::new();
    let name = |rest: &mut &str| -> Option<String> {
        let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
        let name = &rest[..end];
        if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        *rest = &rest[end..];
        Some(name.to_owned())
    };
    let Some(root) = name(&mut rest) else {
        return Err(if code.is_empty() { "say which value, like ${name}".into() } else { SAYS.into() });
    };
    names.push(root.clone());
    let mut value = Expr::Var(root);
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('.') {
            rest = after;
            let field = name(&mut rest).ok_or(SAYS)?;
            value = Expr::Field(Box::new(value), field);
        } else if let Some(after) = rest.strip_prefix('[') {
            rest = after.trim_start();
            let from = index(&mut rest, &mut names, &name).ok_or(SAYS)?;
            rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix("..") {
                rest = after.trim_start();
                let to = index(&mut rest, &mut names, &name).ok_or(SAYS)?;
                value = Expr::Slice(Box::new(value), Box::new(from), Box::new(to));
            } else {
                value = Expr::Index(Box::new(value), Box::new(from));
            }
            rest = rest.trim_start().strip_prefix(']').ok_or(SAYS)?;
        } else {
            return Err(SAYS.into());
        }
    }
    Ok((value, names))
}

/// An index: `-2`, `"key"` or a name.
fn index(rest: &mut &str, names: &mut Vec<String>, name: &impl Fn(&mut &str) -> Option<String>) -> Option<Expr> {
    if let Some(after) = rest.strip_prefix('"') {
        let end = after.find('"')?;
        *rest = &after[end + 1..];
        return Some(Expr::Text(after[..end].to_owned()));
    }
    let negative = rest.starts_with('-');
    let digits = &rest[usize::from(negative)..];
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    if end > 0 {
        let number: f64 = rest[..end + usize::from(negative)].parse().ok()?;
        *rest = &digits[end..];
        return Some(Expr::Number(number));
    }
    let found = name(rest)?;
    names.push(found.clone());
    Some(Expr::Var(found))
}

impl Lifted {
    /// The `${…}` on `line`, the first time it's asked, for a line of a test,
    /// a function or a hook. A name in one that `names` doesn't have is a
    /// problem, unless it's a run variable. Gives the holes to fill as the
    /// line plays, or none when one is a problem, kept in `found`.
    pub fn take(&mut self, line: usize, has: &dyn Fn(&str) -> bool) -> Option<Vec<Hole>> {
        let holes = self.holes(line, has);
        holes.map_err(|error| self.found.push(error)).ok()
    }

    fn holes(&mut self, line: usize, has: &dyn Fn(&str) -> bool) -> Result<Vec<Hole>, Error> {
        let Some(spot) = self.spots.get_mut(&line) else {
            return Ok(Vec::new());
        };
        if std::mem::replace(&mut spot.taken, true) {
            return Ok(Vec::new());
        }
        let mut holes = Vec::new();
        for placed in &spot.holes {
            let error = |message: String| Error {
                line,
                column: spot.written[..placed.at].chars().count() + 1,
                message,
                source: spot.written.clone(),
            };
            let code = placed.hole.written();
            let root = &placed.names[0];
            if has(root) {
                if placed.in_regex {
                    return Err(error(format!(
                        "{code} can't go in a regex; match the value with ==, contains or starts with instead"
                    )));
                }
                if let Some(unknown) = placed.names.iter().find(|name| !has(name)) {
                    return Err(error(format!("{code}: `{unknown}` isn't known here")));
                }
                holes.push(placed.hole.clone());
            } else if self.run.may_be(root) {
                if !matches!(placed.hole.path, Expr::Var(_)) {
                    return Err(error(format!("{code}: `{root}` is a run variable, text with no fields or items")));
                }
                // Filled already, or read without the run's variables: it
                // stays as written.
                holes.push(Hole { path: Expr::Text(code), ..placed.hole.clone() });
            } else {
                return Err(error(unknown(root, &code)));
            }
        }
        Ok(holes)
    }

    /// Each `${…}` on lines no test, function or hook took: one naming no
    /// run variable is a problem.
    pub fn untaken(&self) -> Vec<Error> {
        let mut errors = Vec::new();
        for (line, spot) in &self.spots {
            if spot.taken {
                continue;
            }
            for placed in &spot.holes {
                let root = &placed.names[0];
                if !self.run.may_be(root) {
                    errors.push(Error {
                        line: *line,
                        column: spot.written[..placed.at].chars().count() + 1,
                        message: format!(
                            "{}: no such run variable (declare it under [vars.{root}] in slate.toml); a test's values go only in the lines of a test, function or hook",
                            placed.hole.written()
                        ),
                        source: spot.written.clone(),
                    });
                }
            }
        }
        errors
    }

    /// `text` with each token of a run variable put back as `${name}`: for
    /// what the file says outside a test's lines (its app block, a test's
    /// name), which the run fills in itself.
    pub fn restore(&self, text: &mut String) {
        if !text.contains(TOKEN) {
            return;
        }
        for placed in self.spots.values().flat_map(|spot| &spot.holes) {
            *text = text.replace(&placed.hole.token, &placed.hole.written());
        }
    }

    /// An error found in the text as read, pointed at the text as written:
    /// its column, its line, and each token in its message as the `${…}`.
    pub fn place(&self, mut error: Error) -> Error {
        let Some(spot) = self.spots.get(&error.line) else {
            return error;
        };
        let read = &error.source;
        let byte = read.char_indices().nth(error.column.saturating_sub(1)).map_or(read.len(), |(at, _)| at);
        let mut old = byte as isize;
        let mut on = None;
        for span in &spot.spans {
            if byte >= span.new + span.new_len {
                old += span.old_len as isize - span.new_len as isize;
            } else if byte >= span.new {
                old = span.old as isize;
                on = spot.holes.iter().find(|placed| placed.at == span.old);
                break;
            } else {
                break;
            }
        }
        let old = (old.max(0) as usize).min(spot.written.len());
        let old = (0..=old).rev().find(|at| spot.written.is_char_boundary(*at)).unwrap_or(0);
        error.column = spot.written[..old].chars().count() + 1;
        error.source = spot.written.clone();
        for placed in &spot.holes {
            error.message = error.message.replace(&placed.hole.token, &placed.hole.written());
        }
        if let Some(placed) = on {
            error.message = format!(
                "{}; {} goes in text, a selector or a command: where a value goes, write {} itself",
                error.message,
                placed.hole.written(),
                placed.hole.code.trim()
            );
        }
        error
    }
}

/// A `${name}` naming nothing the test has, nor a run variable.
fn unknown(name: &str, code: &str) -> String {
    format!(
        "{code}: `{name}` isn't known here; a value comes from a let, a for loop's variable or a parameter on the lines before, and a run variable is declared under [vars.{name}] in slate.toml"
    )
}

/// Wraps each action that has one of `holes` in it as a [`Fill`] with the
/// holes it has.
pub(super) fn wrap(actions: Vec<Action>, holes: &[Hole]) -> Vec<Action> {
    if holes.is_empty() {
        return actions;
    }
    actions
        .into_iter()
        .map(|action| {
            let shown = format!("{action:?}");
            let has: Vec<Hole> = holes.iter().filter(|hole| shown.contains(&hole.token)).cloned().collect();
            if has.is_empty() { action } else { Action::Fill(Fill { holes: has, action: Box::new(action) }) }
        })
        .collect()
}

/// Each hole's value as text, to put where its token is.
#[derive(Clone, Debug, Default)]
pub struct Values(Vec<(String, String, String)>);

impl Values {
    /// Adds a hole's value.
    pub fn add(&mut self, hole: &Hole, text: String) {
        self.0.push((hole.token.clone(), hole.code.trim().to_owned(), text));
    }

    fn each(&self, text: &str, put: impl Fn(&str) -> String) -> String {
        let mut text = text.to_owned();
        for (token, _, value) in &self.0 {
            if text.contains(token.as_str()) {
                text = text.replace(token.as_str(), &put(value));
            }
        }
        text
    }

    /// Into text as it is: typed text, a label, an id.
    pub fn text(&self, text: &str) -> String {
        self.each(text, str::to_owned)
    }

    /// Into a name that names a file: other than letters, digits, `-`, `_`,
    /// `.` and space becomes `-`, and it doesn't start with `.`.
    pub fn name(&self, text: &str) -> String {
        let name = self.each(text, |value| {
            value
                .chars()
                .map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ') { c } else { '-' })
                .collect()
        });
        // A name as written can't start with `.`: one that does, a value put it there.
        match name.strip_prefix('.') {
            Some(rest) => format!("-{rest}"),
            None => name,
        }
    }

    /// Into a shell command: each value one word for sh, in single quotes.
    pub fn shell(&self, text: &str) -> String {
        self.each(text, |value| format!("'{}'", value.replace('\'', r"'\''")))
    }

    /// Into a URL: before its path starts (`${base}/users`,
    /// `http://localhost:${port}/`) as it is; in its path, query or fragment
    /// percent-encoded, so a value is one piece of data (`/users/${id}`,
    /// `?q=${q}`).
    pub fn url(&self, text: &str) -> String {
        let after_scheme = text.find("://").map_or(0, |at| at + 3);
        let path = text[after_scheme..].find(['/', '?', '#']).map_or(text.len(), |at| after_scheme + at);
        let (head, tail) = text.split_at(path);
        let encode = |value: &str| {
            value
                .bytes()
                .map(|byte| match byte {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (byte as char).to_string(),
                    _ => format!("%{byte:02X}"),
                })
                .collect::<String>()
        };
        self.text(head) + &self.each(tail, encode)
    }

    /// Into a selector's text: in its quotes, escaped; bare, only a name or a
    /// number, which reads as part of an id or a word.
    pub fn selector(&self, text: &str) -> Result<String, String> {
        if !self.0.iter().any(|(token, ..)| text.contains(token.as_str())) {
            return Ok(text.to_owned());
        }
        let mut out = String::with_capacity(text.len());
        let mut quoted = false;
        let mut at = 0;
        'scan: while at < text.len() {
            let rest = &text[at..];
            for (token, code, value) in &self.0 {
                if !rest.starts_with(token.as_str()) {
                    continue;
                }
                if quoted {
                    out.push_str(&value.replace('\\', "\\\\").replace('"', "\\\""));
                } else if !value.is_empty() && value.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
                    out.push_str(value);
                } else {
                    return Err(format!(
                        "${{{code}}} is {value:?}, which a selector can't take bare: put it in quotes, like [id=\"${{{code}}}\"] or text \"${{{code}}}\""
                    ));
                }
                at += token.len();
                continue 'scan;
            }
            let c = rest.chars().next().unwrap_or_default();
            match c {
                '"' => quoted = !quoted,
                '\\' if quoted => {
                    out.push(c);
                    at += 1;
                    if let Some(escaped) = text[at..].chars().next() {
                        out.push(escaped);
                        at += escaped.len_utf8();
                    }
                    continue;
                }
                _ => {}
            }
            out.push(c);
            at += c.len_utf8();
        }
        Ok(out)
    }

    pub fn target(&self, target: &Target) -> Result<Target, String> {
        Ok(match target {
            Target::Id(id) => Target::Id(self.text(id)),
            Target::Match(query) => Target::Match(Query {
                id: query.id.as_deref().map(|id| self.text(id)),
                role: query.role.as_deref().map(|role| self.text(role)),
                label: query.label.as_deref().map(|label| self.text(label)),
            }),
            Target::Select(selector) => {
                let text = self.selector(selector.as_str())?;
                Target::Select(Selector::parse(&text).map_err(|error| format!("selector {text:?}: {error}"))?)
            }
            Target::Ref(id) => Target::Ref(*id),
        })
    }

    /// A step for the app, written as JSON and read back: a selector read
    /// again, a shot's or a tree's name made one for a file.
    pub fn step(&self, step: &Step) -> Result<Step, String> {
        let mut json = serde_json::to_value(step).map_err(|error| error.to_string())?;
        if let Json::Object(form) = &mut json {
            for (kind, inner) in form.iter_mut() {
                match (kind.as_str(), inner) {
                    ("shot" | "tree" | "menus", Json::String(name)) => *name = self.name(name),
                    ("compare", Json::Object(compare)) => {
                        for (key, value) in compare.iter_mut() {
                            match (key.as_str(), value) {
                                ("name", Json::String(name)) => *name = self.name(name),
                                (_, value) => self.json(value)?,
                            }
                        }
                    }
                    (_, inner) => self.json(inner)?,
                }
            }
        }
        let step: Step = serde_json::from_value(json).map_err(|error| error.to_string())?;
        statement::check_step(&step)?;
        Ok(step)
    }

    fn json(&self, value: &mut Json) -> Result<(), String> {
        match value {
            Json::String(text) => *text = self.text(text),
            Json::Array(items) => {
                for item in items {
                    self.json(item)?;
                }
            }
            Json::Object(form) => {
                for (key, value) in form.iter_mut() {
                    match (key.as_str(), value) {
                        ("select", Json::String(text)) => *text = self.selector(text)?,
                        (_, value) => self.json(value)?,
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn expr(&self, expr: &Expr) -> Result<Expr, String> {
        let boxed = |expr: &Expr| self.expr(expr).map(Box::new);
        Ok(match expr {
            Expr::Text(text) => Expr::Text(self.text(text)),
            Expr::Number(_) | Expr::Bool(_) | Expr::Var(_) | Expr::Item => expr.clone(),
            Expr::List(items) => Expr::List(items.iter().map(|item| self.expr(item)).collect::<Result<_, _>>()?),
            Expr::Record(fields) => Expr::Record(self.fields(fields)?),
            Expr::Field(value, name) => Expr::Field(boxed(value)?, name.clone()),
            Expr::Read(read, node) => Expr::Read(*read, self.target(node)?),
            Expr::Find { node, fields } => Expr::Find {
                node: self.target(node)?,
                fields: fields.as_ref().map(|fields| self.fields(fields)).transpose()?,
            },
            Expr::Shell { format, command, env, input, timeout } => Expr::Shell {
                format: *format,
                command: self.shell(command),
                env: self.fields(env)?,
                input: input.as_deref().map(boxed).transpose()?,
                timeout: *timeout,
            },
            Expr::Random(list) => Expr::Random(boxed(list)?),
            Expr::RandomBetween(low, high) => Expr::RandomBetween(boxed(low)?, boxed(high)?),
            Expr::Math(left, op, right) => Expr::Math(boxed(left)?, *op, boxed(right)?),
            Expr::Negate(value) => Expr::Negate(boxed(value)?),
            Expr::Pipe(value, stages) => {
                Expr::Pipe(boxed(value)?, stages.iter().map(|stage| self.stage(stage)).collect::<Result<_, _>>()?)
            }
            Expr::Index(value, at) => Expr::Index(boxed(value)?, boxed(at)?),
            Expr::Slice(value, from, to) => Expr::Slice(boxed(value)?, boxed(from)?, boxed(to)?),
            Expr::Null | Expr::Now | Expr::Uuid | Expr::Duration(_) | Expr::Fake(_) => expr.clone(),
            Expr::Coalesce(value, or) => Expr::Coalesce(boxed(value)?, boxed(or)?),
            Expr::Date(value) => Expr::Date(boxed(value)?),
            Expr::File { format, path } => Expr::File { format: *format, path: self.text(path) },
            Expr::Env(name, default) => Expr::Env(self.text(name), default.as_deref().map(boxed).transpose()?),
            Expr::Http { method, url, headers, body, timeout } => Expr::Http {
                method: *method,
                url: self.url(url),
                headers: headers
                    .iter()
                    .map(|(name, value)| Ok((self.text(name), self.expr(value)?)))
                    .collect::<Result<_, String>>()?,
                body: body.as_deref().map(boxed).transpose()?,
                timeout: *timeout,
            },
        })
    }

    fn fields(&self, fields: &[(String, Expr)]) -> Result<Vec<(String, Expr)>, String> {
        fields.iter().map(|(name, value)| Ok((name.clone(), self.expr(value)?))).collect()
    }

    fn stage(&self, stage: &Stage) -> Result<Stage, String> {
        Ok(match stage {
            Stage::Filter(cond) => Stage::Filter(Box::new(self.cond(cond)?)),
            Stage::Sort { by, descending } => {
                Stage::Sort { by: by.as_ref().map(|by| self.expr(by)).transpose()?, descending: *descending }
            }
            Stage::Map(value) => Stage::Map(self.expr(value)?),
            Stage::Replace(pattern, with) => Stage::Replace(pattern.clone(), self.expr(with)?),
            Stage::Capture(_)
            | Stage::AsNumber
            | Stage::AsText
            | Stage::Trim
            | Stage::Upper
            | Stage::Lower
            | Stage::Lines
            | Stage::First
            | Stage::Last
            | Stage::Count => stage.clone(),
            Stage::Keys
            | Stage::Values
            | Stage::Unique
            | Stage::Sum
            | Stage::Min
            | Stage::Max
            | Stage::Round(_)
            | Stage::Length
            | Stage::Flatten => stage.clone(),
            Stage::Has(value) => Stage::Has(self.expr(value)?),
            Stage::Join(value) => Stage::Join(self.expr(value)?),
            Stage::Split(value) => Stage::Split(self.expr(value)?),
            Stage::Format(value) => Stage::Format(self.expr(value)?),
        })
    }

    pub fn cond(&self, cond: &Cond) -> Result<Cond, String> {
        let test = match &cond.test {
            None => None,
            Some(test) => Some(match test {
                Test::Compare(compare, value) => Test::Compare(*compare, self.expr(value)?),
                Test::Between(low, high) => Test::Between(self.expr(low)?, self.expr(high)?),
                Test::Contains(value) => Test::Contains(self.expr(value)?),
                Test::StartsWith(value) => Test::StartsWith(self.expr(value)?),
                Test::Matches(_) | Test::Empty => test.clone(),
            }),
        };
        Ok(Cond { left: self.expr(&cond.left)?, test, not: cond.not })
    }

    pub fn eval(&self, eval: &Eval) -> Result<Eval, String> {
        let statement = match &eval.statement {
            Statement::Let { name, value } => Statement::Let { name: name.clone(), value: self.expr(value)? },
            Statement::Expect { cond, within } => Statement::Expect { cond: self.cond(cond)?, within: *within },
            Statement::Assume(cond) => Statement::Assume(self.cond(cond)?),
            Statement::Type(value) => Statement::Type(self.expr(value)?),
            Statement::Set { node, value } => Statement::Set { node: self.target(node)?, value: self.expr(value)? },
            Statement::Log(value) => Statement::Log(self.expr(value)?),
            Statement::Save { value, name } => Statement::Save { value: self.expr(value)?, name: self.name(name) },
        };
        Ok(Eval { statement, code: self.text(&eval.code) })
    }

    /// A block's first line: a `for`'s list worked out with the values in.
    pub fn flow(&self, flow: &Flow) -> Result<Flow, String> {
        Ok(match flow {
            Flow::For { var, over } => Flow::For {
                var: var.clone(),
                over: match over {
                    Over::Value(value) => Over::Value(self.expr(value)?),
                    Over::Range(low, high) => Over::Range(self.expr(low)?, self.expr(high)?),
                },
            },
            Flow::Retry(_) | Flow::Timeout(_) | Flow::OnError | Flow::Precondition | Flow::Check | Flow::Setup => {
                flow.clone()
            }
            Flow::If => flow.clone(),
            Flow::Window(name) => Flow::Window(self.text(name)),
            Flow::Branch(guard) => Flow::Branch(
                guard
                    .as_ref()
                    .map(|guard| {
                        let ask = match &guard.ask {
                            Ask::Node(check) => Ask::Node(self.check(check)?),
                            Ask::Value(cond) => Ask::Value(self.cond(cond)?),
                        };
                        Ok::<_, String>(Guard { ask, within: guard.within })
                    })
                    .transpose()?,
            ),
        })
    }

    /// A check on a node, as a step's: its selector's values in by the
    /// selector's rules, its text's as they are.
    fn check(&self, check: &Check) -> Result<Check, String> {
        let mut json = serde_json::to_value(check).map_err(|error| error.to_string())?;
        self.json(&mut json)?;
        serde_json::from_value(json).map_err(|error| error.to_string())
    }

    /// The action with the values in it. A block's own lines keep theirs, to
    /// fill as they play.
    pub fn action(&self, action: &Action) -> Result<Action, String> {
        Ok(match action {
            Action::Step(step) => Action::Step(self.step(step)?),
            Action::Record { name, format } => Action::Record { name: self.name(name), format: *format },
            Action::StopRecord(name) => Action::StopRecord(self.name(name)),
            Action::Settle(on) => Action::Settle(*on),
            Action::Value(eval) => Action::Value(self.eval(eval)?),
            Action::Call(call) => Action::Call(Call {
                name: call.name.clone(),
                args: call.args.iter().map(|arg| self.expr(arg)).collect::<Result<_, _>>()?,
                code: self.text(&call.code),
                bind: call.bind.clone(),
            }),
            Action::Block(block) => Action::Block(Block {
                flow: self.flow(&block.flow)?,
                code: self.text(&block.code),
                lines: block.lines.clone(),
            }),
            Action::Return(done) => Action::Return(Return {
                value: done.value.as_ref().map(|value| self.expr(value)).transpose()?,
                code: self.text(&done.code),
            }),
            Action::Fill(fill) => self.action(&fill.action)?,
        })
    }
}

impl Fill {
    /// The action's code with each `${…}` as written, for a report before
    /// it's filled.
    pub fn written(&self, code: &str) -> String {
        self.holes.iter().fold(code.to_owned(), |code, hole| code.replace(&hole.token, &hole.written()))
    }
}
