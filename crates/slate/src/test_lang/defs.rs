//! What a file defines for its tests to use: functions, screens and
//! aliases. One name means one thing: two of them can't claim it.
//!
//! ```text
//! alias send = button "Send"
//!
//! screen inbox, mail = #inbox {
//!   compose = button "Compose"
//!   rows = row in #mail-list
//!   toolbar = #toolbar {
//!     archive = button "Archive"
//!   }
//! }
//!
//! fn open_folder(name, wait = 2) {
//!   ...
//! }
//! ```
//!
//! A screen's fields are found inside its root: `inbox.toolbar.archive` is
//! `button "Archive" in #toolbar in #inbox`. A name goes where a role does
//! in any selector: `click inbox.compose`, `expect count(row in inbox) > 2`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use crate::select::Selector;

use super::{Name, NameKind, Param};

/// A screen, one of its fields, or an alias: a selector with a name.
#[derive(Debug)]
pub(super) struct Ref {
    /// The name it was reached by, with its screen's: `inbox.toolbar`.
    pub path: String,
    pub kind: NameKind,
    /// The line that defines it.
    pub line: usize,
    pub selector: Selector,
    pub fields: BTreeMap<String, Rc<Ref>>,
}

/// The screens and aliases a selector may name.
#[derive(Clone, Debug, Default)]
pub(super) struct Refs {
    names: HashMap<String, Rc<Ref>>,
    /// The names each line used, shared with every clone.
    used: Rc<RefCell<BTreeMap<usize, Vec<Name>>>>,
}

/// A selector's text with the names in it put in as `*:is(...)`.
pub(super) struct Expanded {
    pub text: String,
    /// Each name put in: where it ends in the text as written and in this.
    edits: Vec<(usize, usize)>,
    /// What each name put in was.
    pub used: Vec<Name>,
    /// The selector a name that is the whole selector stands for.
    alone: Option<Selector>,
}

impl Expanded {
    /// Where a byte of the expanded text is in the text as written.
    pub fn original(&self, at: usize) -> usize {
        let mut original = at;
        for (written, expanded) in &self.edits {
            if *expanded <= at {
                original = written + (at - expanded);
            }
        }
        original
    }

    /// The selector read: the name's own when it's the whole of it.
    pub fn whole(self, read: Selector) -> Selector {
        match self.alone {
            Some(alone) if self.edits.len() == 1 && read.as_str() == self.text[..self.edits[0].1].trim() => alone,
            _ => read,
        }
    }
}

impl Refs {
    pub fn insert(&mut self, name: String, value: Rc<Ref>) {
        self.names.insert(name, value);
    }

    /// Records that line `line` used `names`, each once.
    pub fn note(&self, line: usize, names: &[Name]) {
        let mut used = self.used.borrow_mut();
        let noted = used.entry(line).or_default();
        for name in names {
            if !noted.contains(name) {
                noted.push(name.clone());
            }
        }
    }

    /// The names each line used.
    pub fn used(&self) -> BTreeMap<usize, Vec<Name>> {
        self.used.borrow().clone()
    }

    /// `text` (a line from where a selector starts) with the screens and
    /// aliases it names put in, or None when it names none. Only a word
    /// where a role goes is a name: not an id's, a property's, or one in
    /// quotes or brackets.
    pub fn expand(&self, text: &str) -> Result<Option<Expanded>, (usize, String)> {
        if self.names.is_empty() {
            return Ok(None);
        }
        let mut out = String::new();
        let mut edits = Vec::new();
        let mut used = Vec::new();
        let mut alone = None;
        let mut depth = 0usize;
        let mut prev = ' ';
        let mut chars = text.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            match c {
                '"' => {
                    let end = closing(text, at, '"');
                    out.push_str(&text[at..end]);
                    prev = '"';
                    while chars.peek().is_some_and(|(next, _)| *next < end) {
                        chars.next();
                    }
                    continue;
                }
                '[' => depth += 1,
                ']' => depth = depth.saturating_sub(1),
                c if c.is_alphabetic() || c == '_' => {
                    let end = text[at..]
                        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
                        .map_or(text.len(), |len| at + len);
                    let word = text[at..end].trim_end_matches('.');
                    let end = at + word.len();
                    while chars.peek().is_some_and(|(next, _)| *next < end) {
                        chars.next();
                    }
                    let role_place = depth == 0 && !(prev.is_alphanumeric() || "#:-._\"/".contains(prev));
                    prev = word.chars().last().unwrap_or(c);
                    match self.resolve(word, at)? {
                        Some(found) if role_place => {
                            out.push_str("*:is(");
                            out.push_str(found.selector.as_str());
                            out.push(')');
                            if at == 0 {
                                alone = Some(found.selector.clone());
                            }
                            edits.push((end, out.len()));
                            used.push(Name {
                                name: word.to_owned(),
                                kind: found.kind,
                                line: found.line,
                                selector: Some(found.selector.as_str().to_owned()),
                            });
                        }
                        _ => out.push_str(word),
                    }
                    continue;
                }
                _ => {}
            }
            out.push(c);
            prev = c;
        }
        Ok((!edits.is_empty()).then_some(Expanded { text: out, edits, used, alone }))
    }

    /// The screen, field or alias `word` names (`inbox.toolbar.archive`),
    /// if its first part is one. `at` is where it starts, for problems.
    fn resolve(&self, word: &str, at: usize) -> Result<Option<&Rc<Ref>>, (usize, String)> {
        let mut parts = word.split('.');
        let first = parts.next().unwrap_or_default();
        // Anything else, the selector reads (or a value after it does).
        let Some(mut found) = self.names.get(first) else {
            return Ok(None);
        };
        let mut offset = at + first.len() + 1;
        for part in parts {
            let Some(field) = found.fields.get(part) else {
                let has = if found.fields.is_empty() {
                    "none".to_owned()
                } else {
                    found.fields.keys().cloned().collect::<Vec<_>>().join(", ")
                };
                return Err((offset, format!("{} has no field `{part}` (its fields: {has})", found.path)));
            };
            found = field;
            offset += part.len() + 1;
        }
        Ok(Some(found))
    }
}

/// Where quoted text that starts at `at` ends: after its closing mark, or
/// at the end of the text.
fn closing(text: &str, at: usize, mark: char) -> usize {
    let mut chars = text[at + 1..].char_indices();
    while let Some((offset, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == mark {
            return at + 1 + offset + 1;
        }
    }
    text.len()
}

/// A function's name and parameters: what a call is checked against.
#[derive(Clone, Debug)]
pub(super) struct Sig {
    pub params: Vec<Param>,
}

impl Sig {
    /// The problem with calling it with `count` arguments.
    pub fn check(&self, name: &str, count: usize) -> Result<(), String> {
        let least = self.params.iter().filter(|param| param.default.is_none()).count();
        let most = self.params.len();
        if (least..=most).contains(&count) {
            return Ok(());
        }
        let takes = match (least, most) {
            (0, 0) => "no arguments".to_owned(),
            (least, most) if least == most => format!("{most} argument{}", if most == 1 { "" } else { "s" }),
            (least, most) => format!("{least} to {most} arguments"),
        };
        let names: Vec<&str> = self.params.iter().map(|param| param.name.as_str()).collect();
        Err(format!("{name} takes {takes} ({}), not {count}", names.join(", ")))
    }
}

/// Everything a file defines.
#[derive(Debug, Default)]
pub(super) struct Defs {
    pub refs: Rc<Refs>,
    pub functions: HashMap<String, Sig>,
    /// Each name claimed: by what, and on which line.
    claimed: HashMap<String, (&'static str, usize)>,
}

/// Words a name can't be: they say something else where a name goes.
pub(super) const TAKEN: &[&str] = &[
    // The language's own values.
    "it",
    "true",
    "false",
    "text",
    "number",
    "count",
    "node",
    "find",
    "shell",
    "random",
    // Selectors' words.
    "in",
    "parent",
    "of",
    "first",
    "last",
    "nth",
    "nth-last",
    "odd",
    "even",
    // Words lines use around a selector.
    "into",
    "within",
    "to",
    "is",
    "not",
    "and",
    "or",
    "as",
    "at",
    "by",
    "from",
    "times",
    "time",
    "matches",
    "contains",
    "between",
    "with",
    "timeout",
    "error",
    // What starts a line.
    "let",
    "click",
    "double",
    "triple",
    "right",
    "middle",
    "hover",
    "unhover",
    "move",
    "long",
    "tap",
    "focus",
    "type",
    "press",
    "clear",
    "set",
    "choose",
    "scroll",
    "drag",
    "drop",
    "menu",
    "menus",
    "shot",
    "tree",
    "resize",
    "wait",
    "expect",
    "compare",
    "record",
    "stop",
    "for",
    "retry",
    "on",
    "precondition",
    "check",
    "setup",
    "fn",
    "screen",
    "alias",
    "test",
    "app",
];

impl Defs {
    /// Claims `name` for a function, screen or alias (`what`) on `line`.
    pub fn claim(&mut self, name: &str, what: &'static str, line: usize) -> Result<(), String> {
        if TAKEN.contains(&name) {
            return Err(format!("`{name}` is one of the language's own words; call the {what} something else"));
        }
        if let Some((other, at)) = self.claimed.get(name) {
            return Err(format!("`{name}` is already {other} on line {at}: a name means one thing"));
        }
        self.claimed.insert(name.to_owned(), (article(what), line));
        Ok(())
    }

    /// What claims `name`, for a variable that can't take it.
    pub fn claimant(&self, name: &str) -> Option<(&'static str, usize)> {
        self.claimed.get(name).copied()
    }
}

fn article(what: &'static str) -> &'static str {
    match what {
        "function" => "a function",
        "screen" => "a screen",
        _ => "an alias",
    }
}
