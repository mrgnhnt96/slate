//! Selectors: how a step, a test or the server inside an app picks nodes out
//! of an accessibility tree ([`crate::tree`]). No GPUI in here, so the
//! `slate` command and an app read a selector the same way.
//!
//! ```text
//! #send                        the node whose accessibility id is send (#"an id" for any text)
//! button "Send"                a button labelled exactly Send
//! button ~"send"               label contains send, any case
//! button ^"Sen"                label starts with Sen
//! button /Se.d/i               label matches a regex (flags i, m, s, x)
//! *                            any node
//! [value="3"] [label~="in"]    any property: = exactly, ~= contains (any case), ^= starts with
//! [label=/^In/]                a regex on a property
//! [enabled] [!checked]         a flag is on or off; a text or list property is there or not
//!                              (flags: enabled, disabled, focused, selected, checked, expanded,
//!                              busy, invalid, current, hidden, clipped)
//! row in #inbox                rows anywhere inside the inbox
//! #inbox > row                 rows straight under the inbox
//! label "Name" + textbox       the textbox right after the label
//! parent of #send              the node that holds send
//! row:has(#unread-dot)         rows with an unread dot somewhere inside (:has(> x) straight under)
//! row:not([selected])          rows that aren't selected; :is(...) the opposite
//! row:parent-is(#inbox)        rows whose parent is the inbox
//! row in #inbox first          one of several: first, last, nth 2, nth-last 2, 2..5, odd, even
//! button "OK", button "Done"   either
//! ```
//!
//! A role matches the app's name for it or macOS's, without case, spaces or
//! dashes, so `textfield` and `text-field` find a `TextInput` (macOS's
//! `TextField`).
//!
//! What follows a node with no space (`row[selected]`, `row:has(x)`) is part
//! of it. A space before a role's label is fine (`button "Send"`). A filter
//! written after the scope of `in` with a space applies to what the selector
//! finds, not to the scope: `row in #inbox :has(#unread-dot) first` is the
//! first unread row of the inbox. Picks (`first`, `nth 2`, ...) come last and
//! count what the selector found, in the tree's order; filters after a pick
//! narrow what it picked. `in` joins looser than `>` and `+`: `row in #side >
//! list` is a row inside a list straight under `#side`. `parent of` takes the
//! whole selector after it, up to a comma.
//!
//! A hidden node (one marked hidden, or inside one) matches nothing unless
//! that part of the selector names `hidden` (`row[hidden]`, `*[!hidden]`).
//! Nested selectors (`:has`, `:not`, `:is`, `:parent-is`) are read over the
//! whole tree, picks and all.
//!
//! A selector that doesn't read, or names a property a node doesn't have, is
//! an error that gives its column; it never matches more than it says.

use std::fmt;
use std::str::FromStr;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::tree::{Node, NodeState, Tree, same_role};

/// A selector, read and checked.
#[derive(Clone, Debug)]
pub struct Selector {
    text: String,
    alts: Vec<Chain>,
}

/// Why a selector doesn't read, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectorError {
    /// From 1, in characters.
    pub column: usize,
    pub message: String,
}

impl fmt::Display for SelectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (column {})", self.message, self.column)
    }
}

impl std::error::Error for SelectorError {}

impl SelectorError {
    fn at(column: usize, message: impl Into<String>) -> Self {
        Self { column, message: message.into() }
    }

    /// The selector with a caret under the column, then the message:
    ///
    /// ```text
    /// button "Send
    ///        ^ the quoted text has no closing quote
    /// ```
    pub fn pointed(&self, text: &str) -> String {
        format!("{text}\n{}^ {}", " ".repeat(self.column.saturating_sub(1)), self.message)
    }
}

impl Selector {
    /// Reads a whole selector.
    pub fn parse(text: &str) -> Result<Self, SelectorError> {
        let mut parser = Parser::new(text, false);
        let alts = parser.alts()?;
        let next = parser.peek()?;
        if next.tok != Tok::End {
            return Err(unexpected(&next));
        }
        Ok(Self::read(text, alts))
    }

    /// A selector of `text`'s alternatives, its spans from where its
    /// text starts.
    fn read(text: &str, mut alts: Vec<Chain>) -> Self {
        let lead = text.len() - text.trim_start().len();
        let text = text.trim();
        for chain in &mut alts {
            chain.span = chain.span.map(|at| at.saturating_sub(lead).min(text.len()));
        }
        Self { text: text.to_owned(), alts }
    }

    /// This selector, looked for inside what `root` finds: each of its
    /// alternatives' scopes goes `in` the root, its picks after that, so
    /// `row last` inside `#inbox` is `row in #inbox last`.
    pub fn inside(&self, root: &Selector) -> Result<Selector, SelectorError> {
        let root = if root.alts.len() == 1 && root.alts[0].tail.is_empty() {
            root.text.clone()
        } else {
            format!("*:is({})", root.text)
        };
        let alts: Vec<String> = self
            .alts
            .iter()
            .map(|chain| {
                let [start, scope_end, end] = chain.span;
                let tail = self.text[scope_end..end].trim();
                let scope = self.text[start..scope_end].trim();
                if tail.is_empty() { format!("{scope} in {root}") } else { format!("{scope} in {root} {tail}") }
            })
            .collect();
        Selector::parse(&alts.join(", "))
    }

    /// Reads a selector from the start of `text`, stopping where it can't go
    /// on (a word that isn't part of it, like `within`, or a `)` it didn't
    /// open), so a language can write one inline: `wait for #sent within 3s`.
    /// Gives the selector and the byte where the rest of `text` starts.
    pub fn parse_prefix(text: &str) -> Result<(Self, usize), SelectorError> {
        let mut parser = Parser::new(text, true);
        let alts = parser.alts()?;
        let end = parser.soft()?.at;
        Ok((Self::read(&text[..end], alts), end))
    }

    /// The selector as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The nodes it matches, in the tree's order (parents before children).
    pub fn select<'a>(&self, tree: &'a Tree) -> Vec<&'a Node> {
        let index = Index::new(tree);
        let found = index.selector(self);
        index.nodes.iter().zip(found).filter(|(_, found)| *found).map(|(node, _)| *node).collect()
    }

    /// One node with nothing else to it: a role, a label or an id, all
    /// exact, as the JSON forms of a step's target name it.
    pub(crate) fn exact(text: String, role: Option<&str>, label: Option<&str>, id: Option<&str>) -> Self {
        let equals = |prop, value: &str| Part {
            filter: Filter::Prop(PropFilter { prop, test: Test::Equals(value.to_owned()), negate: false }),
            trailing: false,
        };
        let mut parts = Vec::new();
        parts.extend(label.map(|label| equals(Prop::Label, label)));
        parts.extend(id.map(|id| equals(Prop::Id, id)));
        let head = Compound { role: role.map(str::to_owned), parts };
        let scope = Scope::Path { path: Path { head, rest: Vec::new() }, within: None };
        let span = [0, text.len(), text.len()];
        Self { text, alts: vec![Chain { scope, tail: Vec::new(), span }] }
    }
}

impl PartialEq for Selector {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl FromStr for Selector {
    type Err = SelectorError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl Serialize for Selector {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for Selector {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(|error| serde::de::Error::custom(format!("selector {text:?}: {error}")))
    }
}

impl Tree {
    /// The nodes `selector` matches, in the tree's order.
    pub fn select(&self, selector: &Selector) -> Vec<&Node> {
        selector.select(self)
    }
}

// ---------------------------------------------------------------------------
// What a selector says

/// One side of a comma.
#[derive(Clone, Debug)]
struct Chain {
    scope: Scope,
    /// Picks, and filters after a pick, in order.
    tail: Vec<Tail>,
    /// Bytes in its text: where it starts, where its scope ends and where
    /// it ends.
    span: [usize; 3],
}

#[derive(Clone, Debug)]
enum Scope {
    /// `a > b + c`, and with `in`, inside what `within` finds.
    Path { path: Path, within: Option<Box<Scope>> },
    /// `parent of ...`.
    ParentOf(Box<Scope>),
}

#[derive(Clone, Debug)]
struct Path {
    head: Compound,
    rest: Vec<(Join, Compound)>,
}

#[derive(Clone, Copy, Debug)]
enum Join {
    /// `>`
    Child,
    /// `+`
    Next,
}

/// One node's description: `button "Send"[enabled]:has(...)`.
#[derive(Clone, Debug)]
struct Compound {
    /// None for any role.
    role: Option<String>,
    parts: Vec<Part>,
}

#[derive(Clone, Debug)]
struct Part {
    filter: Filter,
    /// Written after a space at the end of an `in` scope, so it moves to
    /// what the selector finds.
    trailing: bool,
}

#[derive(Clone, Debug)]
enum Filter {
    Prop(PropFilter),
    Has { direct: bool, selector: Selector },
    Not(Selector),
    Is(Selector),
    ParentIs(Selector),
}

#[derive(Clone, Debug)]
struct PropFilter {
    prop: Prop,
    test: Test,
    negate: bool,
}

#[derive(Clone, Debug)]
enum Test {
    /// `[label]`: a text or list there, a flag on.
    Present,
    Equals(String),
    /// Lowercase.
    Contains(String),
    Starts(String),
    Regex(Regex),
    Flag(bool),
    Number(f32),
}

#[derive(Clone, Debug)]
enum Tail {
    Pick(Pick),
    Filter(Filter),
}

#[derive(Clone, Copy, Debug)]
enum Pick {
    First,
    Last,
    Nth(usize),
    NthLast(usize),
    /// From and to, both counted from 1 and both in.
    Range(usize, usize),
    Odd,
    Even,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Prop {
    Role,
    MacRole,
    Id,
    Label,
    Value,
    View,
    Source,
    Enabled,
    Focused,
    Checked,
    Selected,
    Expanded,
    Disabled,
    Busy,
    Invalid,
    Current,
    Hidden,
    Clipped,
    Actions,
    X,
    Y,
    Width,
    Height,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Flag,
    Number,
    List,
}

const PROPS: &[(&str, Prop)] = &[
    ("role", Prop::Role),
    ("mac_role", Prop::MacRole),
    ("id", Prop::Id),
    ("label", Prop::Label),
    ("value", Prop::Value),
    ("view", Prop::View),
    ("source", Prop::Source),
    ("enabled", Prop::Enabled),
    ("focused", Prop::Focused),
    ("checked", Prop::Checked),
    ("selected", Prop::Selected),
    ("expanded", Prop::Expanded),
    ("disabled", Prop::Disabled),
    ("busy", Prop::Busy),
    ("invalid", Prop::Invalid),
    ("current", Prop::Current),
    ("hidden", Prop::Hidden),
    ("clipped", Prop::Clipped),
    ("actions", Prop::Actions),
    ("x", Prop::X),
    ("y", Prop::Y),
    ("width", Prop::Width),
    ("height", Prop::Height),
];

impl Prop {
    fn kind(self) -> Kind {
        match self {
            Prop::Role | Prop::MacRole | Prop::Id | Prop::Label | Prop::Value | Prop::View | Prop::Source => Kind::Text,
            Prop::Enabled
            | Prop::Focused
            | Prop::Checked
            | Prop::Selected
            | Prop::Expanded
            | Prop::Disabled
            | Prop::Busy
            | Prop::Invalid
            | Prop::Current
            | Prop::Hidden
            | Prop::Clipped => Kind::Flag,
            Prop::Actions => Kind::List,
            Prop::X | Prop::Y | Prop::Width | Prop::Height => Kind::Number,
        }
    }
}

const KEYWORDS: &[&str] = &["in", "parent", "first", "last", "nth", "nth-last", "odd", "even"];

impl Filter {
    /// Whether it says anything about `hidden`, which lets its node be hidden.
    fn names_hidden(&self) -> bool {
        matches!(self, Filter::Prop(PropFilter { prop: Prop::Hidden, .. }))
    }
}

impl Scope {
    /// The parts written with a space at its end, to move to what an `in`
    /// selector finds. `parent of` keeps its own.
    fn take_trailing(&mut self) -> Vec<Part> {
        match self {
            Scope::Path { path, .. } => {
                let last = path.last();
                let (trailing, kept): (Vec<Part>, Vec<Part>) =
                    std::mem::take(&mut last.parts).into_iter().partition(|part| part.trailing);
                last.parts = kept;
                trailing
            }
            Scope::ParentOf(_) => Vec::new(),
        }
    }
}

impl Path {
    fn last(&mut self) -> &mut Compound {
        self.rest.last_mut().map_or(&mut self.head, |(_, compound)| compound)
    }
}

impl Compound {
    /// It isn't the last thing written, so nothing in it trails.
    fn settle(&mut self) {
        for part in &mut self.parts {
            part.trailing = false;
        }
    }
}

// ---------------------------------------------------------------------------
// Reading a selector

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Word(String),
    Number(String),
    /// `2..5`
    Range(usize, usize),
    Str(String),
    Regex(String, String),
    /// `#send` or `#"an id"`
    Id(String),
    Star,
    LBracket,
    RBracket,
    LParen,
    RParen,
    Comma,
    Gt,
    Plus,
    Tilde,
    Caret,
    Bang,
    Eq,
    TildeEq,
    CaretEq,
    Colon,
    End,
}

#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    /// From 1, in characters.
    col: usize,
    /// The byte it starts at.
    at: usize,
    /// Whether a space comes before it.
    spaced: bool,
}

struct Lexer<'a> {
    text: &'a str,
    chars: Vec<(usize, char)>,
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, chars: text.char_indices().collect(), pos: 0 }
    }

    fn peek_char(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.pos + ahead).map(|(_, c)| *c)
    }

    fn byte(&self, pos: usize) -> usize {
        self.chars.get(pos).map_or(self.text.len(), |(byte, _)| *byte)
    }

    /// Skips spaces; the column and byte of what comes next, and whether
    /// there were any.
    fn skip_space(&mut self) -> (usize, usize, bool) {
        let start = self.pos;
        while self.peek_char(0).is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
        (self.pos + 1, self.byte(self.pos), self.pos > start || start == 0)
    }

    fn next(&mut self) -> Result<Token, SelectorError> {
        let (col, at, spaced) = self.skip_space();
        let token = |tok| Token { tok, col, at, spaced };
        let Some(c) = self.peek_char(0) else {
            return Ok(token(Tok::End));
        };
        self.pos += 1;
        let single = match c {
            '*' => Some(Tok::Star),
            '[' => Some(Tok::LBracket),
            ']' => Some(Tok::RBracket),
            '(' => Some(Tok::LParen),
            ')' => Some(Tok::RParen),
            ',' => Some(Tok::Comma),
            '>' => Some(Tok::Gt),
            '+' => Some(Tok::Plus),
            '!' => Some(Tok::Bang),
            '=' => Some(Tok::Eq),
            ':' => Some(Tok::Colon),
            _ => None,
        };
        if let Some(tok) = single {
            return Ok(token(tok));
        }
        let tok = match c {
            '~' | '^' if self.peek_char(0) == Some('=') => {
                self.pos += 1;
                if c == '~' { Tok::TildeEq } else { Tok::CaretEq }
            }
            '~' => Tok::Tilde,
            '^' => Tok::Caret,
            '"' => Tok::Str(self.string(col)?),
            '/' => self.regex(col)?,
            '#' if self.peek_char(0) == Some('"') => {
                self.pos += 1;
                Tok::Id(self.string(col + 1)?)
            }
            '#' => {
                let start = self.pos;
                while self.peek_char(0).is_some_and(|c| !c.is_whitespace() && !"[]():,>+\"#=".contains(c)) {
                    self.pos += 1;
                }
                if self.pos == start {
                    return Err(SelectorError::at(col, "# needs an id after it, like #send (or #\"an id\")"));
                }
                Tok::Id(self.text[self.byte(start)..self.byte(self.pos)].to_owned())
            }
            c if c.is_ascii_digit() || (c == '-' && self.peek_char(0).is_some_and(|c| c.is_ascii_digit())) => {
                self.number(col)?
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = self.pos - 1;
                while self.peek_char(0).is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_') {
                    self.pos += 1;
                }
                Tok::Word(self.text[self.byte(start)..self.byte(self.pos)].to_owned())
            }
            c => return Err(SelectorError::at(col, format!("`{c}` can't go in a selector"))),
        };
        Ok(token(tok))
    }

    /// Quoted text, after its opening quote.
    fn string(&mut self, col: usize) -> Result<String, SelectorError> {
        let mut text = String::new();
        loop {
            let Some(c) = self.peek_char(0) else {
                return Err(SelectorError::at(col, "the quoted text has no closing quote"));
            };
            self.pos += 1;
            match c {
                '"' => return Ok(text),
                '\\' => {
                    let escaped = match self.peek_char(0) {
                        Some('"') => '"',
                        Some('\\') => '\\',
                        Some('n') => '\n',
                        Some('t') => '\t',
                        _ => {
                            return Err(SelectorError::at(self.pos, "a \\ in quoted text goes before \", \\, n or t"));
                        }
                    };
                    self.pos += 1;
                    text.push(escaped);
                }
                c => text.push(c),
            }
        }
    }

    /// `/pattern/flags`, after its opening slash.
    fn regex(&mut self, col: usize) -> Result<Tok, SelectorError> {
        let mut pattern = String::new();
        loop {
            let Some(c) = self.peek_char(0) else {
                return Err(SelectorError::at(col, "the regex has no closing /"));
            };
            self.pos += 1;
            match c {
                '/' => break,
                '\\' if self.peek_char(0) == Some('/') => {
                    self.pos += 1;
                    pattern.push('/');
                }
                '\\' => {
                    pattern.push('\\');
                    if let Some(next) = self.peek_char(0) {
                        self.pos += 1;
                        pattern.push(next);
                    }
                }
                c => pattern.push(c),
            }
        }
        let mut flags = String::new();
        while let Some(c) = self.peek_char(0).filter(char::is_ascii_alphabetic) {
            if !"imsx".contains(c) {
                return Err(SelectorError::at(self.pos + 1, format!("`{c}` isn't a regex flag (i, m, s, x)")));
            }
            self.pos += 1;
            flags.push(c);
        }
        Ok(Tok::Regex(pattern, flags))
    }

    /// A number or a range `2..5`, after its first character.
    fn number(&mut self, col: usize) -> Result<Tok, SelectorError> {
        let start = self.pos - 1;
        let digits = |lexer: &mut Self| {
            while lexer.peek_char(0).is_some_and(|c| c.is_ascii_digit()) {
                lexer.pos += 1;
            }
        };
        digits(self);
        if self.peek_char(0) == Some('.') && self.peek_char(1) == Some('.') {
            let from = &self.text[self.byte(start)..self.byte(self.pos)];
            self.pos += 2;
            let to_start = self.pos;
            digits(self);
            let to = &self.text[self.byte(to_start)..self.byte(self.pos)];
            let (Ok(from), Ok(to)) = (from.parse::<usize>(), to.parse::<usize>()) else {
                return Err(SelectorError::at(col, "a range is two counts from 1, like 2..5"));
            };
            if from == 0 {
                return Err(SelectorError::at(col, "a range counts from 1"));
            }
            if to < from {
                return Err(SelectorError::at(col, format!("the range {from}..{to} ends before it starts")));
            }
            return Ok(Tok::Range(from, to));
        }
        if self.peek_char(0) == Some('.') && self.peek_char(1).is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
            digits(self);
        }
        Ok(Tok::Number(self.text[self.byte(start)..self.byte(self.pos)].to_owned()))
    }
}

struct Parser<'a> {
    lexer: Lexer<'a>,
    peeked: Option<Result<Token, SelectorError>>,
    /// Reading the start of a longer line: stop, rather than fail, at what
    /// can't go on the selector.
    prefix: bool,
    /// Inside brackets or parentheses, where a prefix can't stop.
    depth: usize,
}

type Read<T> = Result<T, SelectorError>;

impl<'a> Parser<'a> {
    fn new(text: &'a str, prefix: bool) -> Self {
        Self { lexer: Lexer::new(text), peeked: None, prefix, depth: 0 }
    }

    fn peek(&mut self) -> Read<Token> {
        if self.peeked.is_none() {
            let start = self.lexer.pos;
            let next = self.lexer.next();
            if next.is_err() {
                // Leave the lexer where the bad token starts, for `soft`.
                self.lexer.pos = start;
                self.lexer.skip_space();
            }
            self.peeked = Some(next);
        }
        self.peeked.clone().expect("peeked")
    }

    /// What comes next where a prefix may end: anything that doesn't read
    /// as a token ends it.
    fn soft(&mut self) -> Read<Token> {
        match self.peek() {
            Err(_) if self.prefix && self.depth == 0 => {
                let pos = self.lexer.pos;
                Ok(Token { tok: Tok::End, col: pos + 1, at: self.lexer.byte(pos), spaced: true })
            }
            next => next,
        }
    }

    fn bump(&mut self) -> Read<Token> {
        let token = self.peek()?;
        self.peeked = None;
        Ok(token)
    }

    fn alts(&mut self) -> Read<Vec<Chain>> {
        let mut alts = vec![self.chain()?];
        while self.soft()?.tok == Tok::Comma {
            self.bump()?;
            alts.push(self.chain()?);
        }
        Ok(alts)
    }

    fn chain(&mut self) -> Read<Chain> {
        let start = self.peek()?.at;
        let scope = self.scope()?;
        let scope_end = self.soft()?.at;
        let mut tail = Vec::new();
        loop {
            let next = self.soft()?;
            if let Some(pick) = self.pick(&next)? {
                tail.push(Tail::Pick(pick));
            } else if !tail.is_empty() && starts_part(&next.tok) {
                tail.push(Tail::Filter(self.part()?));
            } else {
                break;
            }
        }
        let end = self.soft()?.at;
        Ok(Chain { scope, tail, span: [start, scope_end, end] })
    }

    fn scope(&mut self) -> Read<Scope> {
        let next = self.peek()?;
        if next.tok == Tok::Word("parent".into()) {
            self.bump()?;
            let of = self.peek()?;
            if of.tok != Tok::Word("of".into()) {
                return Err(SelectorError::at(of.col, "`parent` goes with `of`, like parent of #send"));
            }
            self.bump()?;
            return Ok(Scope::ParentOf(Box::new(self.scope()?)));
        }
        let mut path = self.path()?;
        if self.soft()?.tok != Tok::Word("in".into()) {
            return Ok(Scope::Path { path, within: None });
        }
        self.bump()?;
        path.last().settle();
        let mut within = self.scope()?;
        let trailing = within.take_trailing();
        path.last().parts.extend(trailing);
        Ok(Scope::Path { path, within: Some(Box::new(within)) })
    }

    fn path(&mut self) -> Read<Path> {
        let head = self.compound()?;
        let mut path = Path { head, rest: Vec::new() };
        loop {
            let join = match self.soft()?.tok {
                Tok::Gt => Join::Child,
                Tok::Plus => Join::Next,
                _ => return Ok(path),
            };
            self.bump()?;
            path.last().settle();
            let compound = self.compound()?;
            path.rest.push((join, compound));
        }
    }

    fn compound(&mut self) -> Read<Compound> {
        let start = self.peek()?;
        let mut compound = Compound { role: None, parts: Vec::new() };
        let mut first = true;
        let mut after_role = false;
        match &start.tok {
            Tok::Word(word) if !KEYWORDS.contains(&word.as_str()) => {
                self.bump()?;
                compound.role = Some(word.clone());
                first = false;
                after_role = true;
            }
            Tok::Star => {
                self.bump()?;
                first = false;
            }
            tok if starts_part(tok) => {}
            _ => return Err(expected_node(&start)),
        }
        let mut trailing = false;
        loop {
            let next = self.soft()?;
            if !starts_part(&next.tok) {
                return Ok(compound);
            }
            if next.spaced && !first && !(after_role && starts_text(&next.tok)) {
                trailing = true;
            }
            let filter = self.part()?;
            compound.parts.push(Part { filter, trailing });
            first = false;
            after_role = false;
        }
    }

    fn part(&mut self) -> Read<Filter> {
        let token = self.bump()?;
        let label = |test| Ok(Filter::Prop(PropFilter { prop: Prop::Label, test, negate: false }));
        match token.tok {
            Tok::Str(text) => label(Test::Equals(text)),
            Tok::Tilde => label(Test::Contains(self.attached_text(&token, "~")?.to_lowercase())),
            Tok::Caret => label(Test::Starts(self.attached_text(&token, "^")?)),
            Tok::Regex(pattern, flags) => label(Test::Regex(regex(&pattern, &flags, token.col)?)),
            Tok::Id(id) => Ok(Filter::Prop(PropFilter { prop: Prop::Id, test: Test::Equals(id), negate: false })),
            Tok::LBracket => self.property(token.col),
            Tok::Colon => self.pseudo(token.col),
            _ => Err(expected_node(&token)),
        }
    }

    /// The quoted text straight after a `~` or `^`.
    fn attached_text(&mut self, sign: &Token, name: &str) -> Read<String> {
        let next = self.peek()?;
        match next.tok {
            Tok::Str(text) if !next.spaced => {
                self.bump()?;
                Ok(text)
            }
            _ => Err(SelectorError::at(sign.col, format!("{name} goes right before quoted text, like {name}\"send\""))),
        }
    }

    /// `[prop]`, `[!prop]`, `[prop="v"]`, `[prop~="v"]`, `[prop^="v"]`,
    /// `[prop=/re/]`, after its `[`.
    fn property(&mut self, open: usize) -> Read<Filter> {
        self.depth += 1;
        let mut negate = false;
        if self.peek()?.tok == Tok::Bang {
            self.bump()?;
            negate = true;
        }
        let name = self.bump()?;
        let Tok::Word(word) = &name.tok else {
            return Err(SelectorError::at(
                name.col,
                "[ goes before a property's name, like [enabled] or [value=\"3\"]",
            ));
        };
        let Some(&(_, prop)) = PROPS.iter().find(|(known, _)| known == word) else {
            let known: Vec<&str> = PROPS.iter().map(|(name, _)| *name).collect();
            return Err(SelectorError::at(
                name.col,
                format!("a node has no property `{word}`; it has {}", known.join(", ")),
            ));
        };
        let op = self.bump()?;
        let test = match op.tok {
            Tok::RBracket => {
                if prop.kind() == Kind::Number {
                    return Err(SelectorError::at(
                        name.col,
                        format!("`{word}` is a number: compare it, like [{word}=100]"),
                    ));
                }
                self.depth -= 1;
                return Ok(Filter::Prop(PropFilter { prop, test: Test::Present, negate }));
            }
            Tok::Eq | Tok::TildeEq | Tok::CaretEq => {
                let value = self.bump()?;
                property_test(prop, word, &op.tok, value)?
            }
            _ => {
                return Err(SelectorError::at(op.col, format!("after `{word}` comes ], =, ~= or ^=")));
            }
        };
        let close = self.bump()?;
        if close.tok != Tok::RBracket {
            return Err(SelectorError::at(close.col, format!("the [ at column {open} has no ]")));
        }
        self.depth -= 1;
        Ok(Filter::Prop(PropFilter { prop, test, negate }))
    }

    /// `:has(...)`, `:has(> ...)`, `:not(...)`, `:is(...)`,
    /// `:parent-is(...)`, after its `:`.
    fn pseudo(&mut self, colon: usize) -> Read<Filter> {
        let name = self.bump()?;
        let known = "a filter is :has(...), :not(...), :is(...) or :parent-is(...)";
        let Tok::Word(word) = &name.tok else {
            return Err(SelectorError::at(colon, known));
        };
        if name.spaced || !["has", "not", "is", "parent-is"].contains(&word.as_str()) {
            return Err(SelectorError::at(colon, format!("`:{word}` isn't a filter; {known}")));
        }
        let open = self.bump()?;
        if open.tok != Tok::LParen {
            return Err(SelectorError::at(
                open.col,
                format!(":{word} takes a selector in parentheses, like :{word}(#send)"),
            ));
        }
        self.depth += 1;
        let mut direct = false;
        if word == "has" && self.peek()?.tok == Tok::Gt {
            self.bump()?;
            direct = true;
        }
        let start = self.peek()?.at;
        let alts = self.alts()?;
        let close = self.peek()?;
        if close.tok != Tok::RParen {
            return Err(if close.tok == Tok::End {
                SelectorError::at(open.col, format!("the ( at column {} has no )", open.col))
            } else {
                unexpected(&close)
            });
        }
        self.bump()?;
        self.depth -= 1;
        let selector = Selector { text: self.lexer.text[start..close.at].trim().to_owned(), alts };
        Ok(match word.as_str() {
            "has" => Filter::Has { direct, selector },
            "not" => Filter::Not(selector),
            "is" => Filter::Is(selector),
            _ => Filter::ParentIs(selector),
        })
    }

    fn pick(&mut self, next: &Token) -> Read<Option<Pick>> {
        let pick = match &next.tok {
            Tok::Range(from, to) => Pick::Range(*from, *to),
            Tok::Word(word) => match word.as_str() {
                "first" => Pick::First,
                "last" => Pick::Last,
                "odd" => Pick::Odd,
                "even" => Pick::Even,
                "nth" | "nth-last" => {
                    self.bump()?;
                    let count = self.peek()?;
                    let n = match &count.tok {
                        Tok::Number(n) => n.parse::<usize>().ok().filter(|n| *n > 0),
                        _ => None,
                    };
                    let Some(n) = n else {
                        return Err(SelectorError::at(
                            count.col,
                            format!("{word} takes a count from 1, like {word} 2"),
                        ));
                    };
                    self.bump()?;
                    return Ok(Some(if word == "nth" { Pick::Nth(n) } else { Pick::NthLast(n) }));
                }
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        self.bump()?;
        Ok(Some(pick))
    }
}

fn starts_text(tok: &Tok) -> bool {
    matches!(tok, Tok::Str(_) | Tok::Tilde | Tok::Caret | Tok::Regex(..))
}

fn starts_part(tok: &Tok) -> bool {
    starts_text(tok) || matches!(tok, Tok::Id(_) | Tok::LBracket | Tok::Colon)
}

fn expected_node(token: &Token) -> SelectorError {
    let what = match &token.tok {
        Tok::End => "the end".to_owned(),
        Tok::Word(word) => format!("`{word}`"),
        _ => "this".to_owned(),
    };
    SelectorError::at(
        token.col,
        format!("expected a node, not {what}: a role like button, #id, \"label\", [property] or :has(...)"),
    )
}

fn unexpected(token: &Token) -> SelectorError {
    let message = match &token.tok {
        Tok::Word(word) => {
            format!("`{word}` can't go here: a label goes in quotes (\"{word}\"), and nodes join with in, > or +")
        }
        Tok::RParen => "there's no ( for this )".to_owned(),
        Tok::RBracket => "there's no [ for this ]".to_owned(),
        Tok::Number(n) => format!("`{n}` can't go here: a pick is nth {n}"),
        _ => "this can't go here".to_owned(),
    };
    SelectorError::at(token.col, message)
}

fn regex(pattern: &str, flags: &str, col: usize) -> Read<Regex> {
    RegexBuilder::new(pattern)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .ignore_whitespace(flags.contains('x'))
        .build()
        .map_err(|error| SelectorError::at(col, format!("the regex doesn't read: {error}")))
}

/// What `[name op value]` tests, checked against the kind of property.
fn property_test(prop: Prop, name: &str, op: &Tok, value: Token) -> Read<Test> {
    let col = value.col;
    let text = match &value.tok {
        Tok::Str(text) | Tok::Word(text) | Tok::Number(text) => Some(text.clone()),
        _ => None,
    };
    match (prop.kind(), op) {
        (Kind::Flag, Tok::Eq) => match text.as_deref() {
            Some("true") => Ok(Test::Flag(true)),
            Some("false") => Ok(Test::Flag(false)),
            _ => Err(SelectorError::at(col, format!("`{name}` is on or off: [{name}], [!{name}] or [{name}=false]"))),
        },
        (Kind::Flag, _) => {
            Err(SelectorError::at(col, format!("`{name}` is on or off: [{name}], [!{name}] or [{name}=false]")))
        }
        (Kind::Number, Tok::Eq) => match text.as_deref().map(str::parse::<f32>) {
            Some(Ok(number)) if number.is_finite() => Ok(Test::Number(number)),
            _ => Err(SelectorError::at(col, format!("`{name}` is a number, like [{name}=100]"))),
        },
        (Kind::Number, _) => Err(SelectorError::at(col, format!("`{name}` is a number: compare it with ="))),
        (_, Tok::Eq) => match value.tok {
            Tok::Regex(pattern, flags) => Ok(Test::Regex(regex(&pattern, &flags, col)?)),
            _ => text.map(Test::Equals).ok_or_else(|| missing_value(col, name)),
        },
        (_, Tok::TildeEq) => {
            text.map(|text| Test::Contains(text.to_lowercase())).ok_or_else(|| missing_value(col, name))
        }
        (_, _) => text.map(Test::Starts).ok_or_else(|| missing_value(col, name)),
    }
}

fn missing_value(col: usize, name: &str) -> SelectorError {
    SelectorError::at(col, format!("`{name}` compares with quoted text, like [{name}=\"Send\"]"))
}

// ---------------------------------------------------------------------------
// Matching

/// The tree's nodes in order, parents before children, with what a selector
/// asks of each one's place.
struct Index<'a> {
    nodes: Vec<&'a Node>,
    parent: Vec<Option<usize>>,
    /// The sibling before it, hidden ones skipped.
    previous: Vec<Option<usize>>,
    /// Hidden, or inside a hidden node.
    hidden: Vec<bool>,
}

/// One bool per node, in the index's order.
type Set = Vec<bool>;

impl<'a> Index<'a> {
    fn new(tree: &'a Tree) -> Self {
        let mut index = Self { nodes: Vec::new(), parent: Vec::new(), previous: Vec::new(), hidden: Vec::new() };
        index.add(&tree.nodes, None, false);
        index
    }

    fn add(&mut self, nodes: &'a [Node], parent: Option<usize>, parent_hidden: bool) {
        let mut previous = None;
        for node in nodes {
            let at = self.nodes.len();
            let hidden = parent_hidden || node.hidden;
            self.nodes.push(node);
            self.parent.push(parent);
            self.previous.push(previous);
            self.hidden.push(hidden);
            if !hidden {
                previous = Some(at);
            }
            self.add(&node.children, Some(at), hidden);
        }
    }

    fn len(&self) -> usize {
        self.nodes.len()
    }

    fn selector(&self, selector: &Selector) -> Set {
        let mut found = vec![false; self.len()];
        for chain in &selector.alts {
            for (found, also) in found.iter_mut().zip(self.chain(chain)) {
                *found |= also;
            }
        }
        found
    }

    fn chain(&self, chain: &Chain) -> Set {
        let found = self.scope(&chain.scope);
        if chain.tail.is_empty() {
            return found;
        }
        let mut list: Vec<usize> = (0..self.len()).filter(|at| found[*at]).collect();
        for tail in &chain.tail {
            match tail {
                Tail::Pick(pick) => list = pick.apply(list),
                Tail::Filter(filter) => {
                    let keep = self.filter(filter);
                    list.retain(|at| keep[*at]);
                }
            }
        }
        let mut found = vec![false; self.len()];
        for at in list {
            found[at] = true;
        }
        found
    }

    fn scope(&self, scope: &Scope) -> Set {
        match scope {
            Scope::ParentOf(inner) => {
                let inner = self.scope(inner);
                let mut found = vec![false; self.len()];
                for at in (0..self.len()).filter(|at| inner[*at]) {
                    if let Some(parent) = self.parent[at].filter(|parent| !self.hidden[*parent]) {
                        found[parent] = true;
                    }
                }
                found
            }
            Scope::Path { path, within } => {
                let mut found = self.path(path);
                if let Some(within) = within {
                    let under = self.under(&self.scope(within));
                    for (found, under) in found.iter_mut().zip(under) {
                        *found &= under;
                    }
                }
                found
            }
        }
    }

    /// The nodes with an ancestor in `set`.
    fn under(&self, set: &Set) -> Set {
        let mut under = vec![false; self.len()];
        for at in 0..self.len() {
            if let Some(parent) = self.parent[at] {
                under[at] = set[parent] || under[parent];
            }
        }
        under
    }

    fn path(&self, path: &Path) -> Set {
        let mut found = self.compound(&path.head);
        for (join, compound) in &path.rest {
            let next = self.compound(compound);
            let before = match join {
                Join::Child => &self.parent,
                Join::Next => &self.previous,
            };
            found = (0..self.len()).map(|at| next[at] && before[at].is_some_and(|before| found[before])).collect();
        }
        found
    }

    fn compound(&self, compound: &Compound) -> Set {
        let shows_hidden = compound.parts.iter().any(|part| part.filter.names_hidden());
        let mut found: Set = (0..self.len())
            .map(|at| {
                let node = self.nodes[at];
                (shows_hidden || !self.hidden[at])
                    && compound
                        .role
                        .as_deref()
                        .is_none_or(|role| same_role(role, &node.role) || same_role(role, &node.mac_role))
            })
            .collect();
        for part in &compound.parts {
            for (found, keep) in found.iter_mut().zip(self.filter(&part.filter)) {
                *found &= keep;
            }
        }
        found
    }

    fn filter(&self, filter: &Filter) -> Set {
        match filter {
            Filter::Prop(prop) => (0..self.len()).map(|at| prop.matches(self.nodes[at], self.hidden[at])).collect(),
            Filter::Has { direct, selector } => {
                let inside = self.selector(selector);
                let mut found = vec![false; self.len()];
                // Children come after their parent, so going backwards each
                // node is settled before its parent hears of it.
                for at in (0..self.len()).rev() {
                    if let Some(parent) = self.parent[at]
                        && (inside[at] || (!direct && found[at]))
                    {
                        found[parent] = true;
                    }
                }
                found
            }
            Filter::Not(selector) => self.selector(selector).into_iter().map(|found| !found).collect(),
            Filter::Is(selector) => self.selector(selector),
            Filter::ParentIs(selector) => {
                let parents = self.selector(selector);
                self.parent.iter().map(|parent| parent.is_some_and(|parent| parents[parent])).collect()
            }
        }
    }
}

impl Pick {
    fn apply(self, list: Vec<usize>) -> Vec<usize> {
        let one = |at: Option<usize>| at.and_then(|at| list.get(at).copied()).into_iter().collect();
        match self {
            Pick::First => one(Some(0)),
            Pick::Last => one(list.len().checked_sub(1)),
            Pick::Nth(n) => one(Some(n - 1)),
            Pick::NthLast(n) => one(list.len().checked_sub(n)),
            Pick::Range(from, to) => list.into_iter().skip(from - 1).take(to - from + 1).collect(),
            Pick::Odd => list.into_iter().step_by(2).collect(),
            Pick::Even => list.into_iter().skip(1).step_by(2).collect(),
        }
    }
}

impl PropFilter {
    fn matches(&self, node: &Node, hidden: bool) -> bool {
        let text = |text: Option<&str>| -> bool {
            let Some(text) = text else {
                return false;
            };
            let role = matches!(self.prop, Prop::Role | Prop::MacRole);
            match &self.test {
                Test::Present => !text.is_empty(),
                Test::Equals(wanted) if role => same_role(wanted, text),
                Test::Equals(wanted) => text == wanted,
                Test::Contains(wanted) => text.to_lowercase().contains(wanted),
                Test::Starts(wanted) => text.starts_with(wanted.as_str()),
                Test::Regex(regex) => regex.is_match(text),
                Test::Flag(_) | Test::Number(_) => false,
            }
        };
        let flag = |on: bool| match self.test {
            Test::Flag(wanted) => on == wanted,
            _ => on,
        };
        let number = |value: f32| matches!(self.test, Test::Number(wanted) if (value - wanted).abs() < 0.01);
        let found = match self.prop {
            Prop::Role => text(Some(&node.role)),
            Prop::MacRole => text(Some(&node.mac_role)),
            Prop::Id => text(node.id.as_deref()),
            Prop::Label => text(node.label.as_deref()),
            Prop::Value => text(node.value.as_deref()),
            Prop::View => text(node.view.as_deref()),
            Prop::Source => text(node.source.as_deref()),
            Prop::Enabled => flag(node.enabled),
            Prop::Focused => flag(node.is(NodeState::Focused)),
            Prop::Checked => flag(node.is(NodeState::Checked)),
            Prop::Selected => flag(node.is(NodeState::Selected)),
            Prop::Expanded => flag(node.is(NodeState::Expanded)),
            Prop::Disabled => flag(node.is(NodeState::Disabled)),
            Prop::Busy => flag(node.is(NodeState::Busy)),
            Prop::Invalid => flag(node.is(NodeState::Invalid)),
            Prop::Current => flag(node.is(NodeState::Current)),
            Prop::Hidden => flag(hidden),
            Prop::Clipped => flag(node.clipped),
            Prop::Actions => match &self.test {
                Test::Present => !node.actions.is_empty(),
                _ => node.actions.iter().any(|action| text(Some(action))),
            },
            Prop::X => number(node.frame.x),
            Prop::Y => number(node.frame.y),
            Prop::Width => number(node.frame.width),
            Prop::Height => number(node.frame.height),
        };
        found != self.negate
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Target;

    /// A mail window: a sidebar of folders (Drafts hidden), an inbox that
    /// scrolls (row-3 scrolled out of it), and a composer with a hidden
    /// offstage group.
    fn mail() -> Tree {
        let mut tree: Tree = serde_json::from_str(include_str!("select/mail.json")).unwrap();
        tree.mark_clipped();
        tree
    }

    /// What `selector` finds in the mail window, each by its id or else
    /// its label.
    fn found(selector: &str) -> Vec<String> {
        let selector = Selector::parse(selector).unwrap_or_else(|error| panic!("{}", error.pointed(selector)));
        mail()
            .select(&selector)
            .into_iter()
            .map(|node| node.id.clone().or(node.label.clone()).unwrap_or(node.role.clone()))
            .collect()
    }

    fn error(selector: &str) -> SelectorError {
        match Selector::parse(selector) {
            Ok(_) => panic!("{selector} should not read"),
            Err(error) => error,
        }
    }

    #[test]
    fn picks_by_id_role_and_label() {
        assert_eq!(found("#send"), ["send"]);
        assert_eq!(found("#\"inbox-list\""), ["inbox-list"]);
        assert_eq!(found("button"), ["send", "cancel"]);
        assert_eq!(found("button \"Send\""), ["send"]);
        assert_eq!(found("button\"Send\""), ["send"]);
        assert_eq!(found("\"Message\""), ["Message", "message"]);
        assert_eq!(found("button#cancel"), ["cancel"]);
        assert_eq!(found("*#send"), ["send"]);
        // macOS's role, and roles without case, spaces or dashes.
        assert_eq!(found("text-field"), ["message"]);
        assert_eq!(found("textinput \"Message\""), ["message"]);
        assert_eq!(found("statictext"), ["Message"]);
        // Exact: no fallback to a near label.
        assert!(found("button \"send\"").is_empty());
        assert!(found("button \"Sen\"").is_empty());
    }

    #[test]
    fn matches_labels_by_contains_start_and_regex() {
        assert_eq!(found("row ~\"LUNCH\""), ["row-0", "row-2"]);
        assert_eq!(found("row ^\"Re:\""), ["row-2"]);
        assert!(found("row ^\"re:\"").is_empty());
        assert_eq!(found("row /^In/"), ["Inbox", "row-1"]);
        assert_eq!(found("row /\\d+$/"), ["row-1"]);
        assert_eq!(found("row /^in/i"), ["Inbox", "row-1"]);
        assert_eq!(found("/a\\/b|Cancel/"), ["cancel"]);
    }

    #[test]
    fn tests_any_property() {
        assert_eq!(found("[value=\"\"]"), ["message"]);
        assert_eq!(found("[value]"), Vec::<String>::new());
        assert_eq!(found("[id~=\"ROW\"]"), ["row-0", "row-1", "row-2", "row-3"]);
        assert_eq!(found("row[id^=\"row-\"][label~=\"lunch\"]"), ["row-0", "row-2"]);
        assert_eq!(found("[label=/^C/]"), ["cc-me", "cancel"]);
        assert_eq!(found("[role=\"button\"]"), ["send", "cancel"]);
        assert_eq!(found("[mac_role=\"ScrollArea\"]"), ["inbox-list"]);
        assert_eq!(found("[actions=\"focus\"]"), ["message"]);
        assert_eq!(found("button[actions~=\"PRESS\"]"), ["send", "cancel"]);
        assert_eq!(found("[width=8]"), ["unread-dot", "unread-dot"]);
        assert_eq!(found("row[y=40]"), ["Inbox"]);
        assert_eq!(found("[x=-1]"), Vec::<String>::new());
        assert_eq!(found("#composer > [!id]"), ["Message"]);
    }

    #[test]
    fn tests_state_flags() {
        assert_eq!(found("button[enabled]"), ["cancel"]);
        assert_eq!(found("button[!enabled]"), ["send"]);
        assert_eq!(found("button[enabled=false]"), ["send"]);
        assert_eq!(found("[focused]"), ["message"]);
        assert_eq!(found("row[selected]"), ["Inbox"]);
        assert_eq!(found("checkbox[!checked]"), ["cc-me"]);
        assert!(found("[checked]").is_empty());
        assert!(found("[expanded]").is_empty());
        assert_eq!(found("button[disabled]"), ["send"]);
        assert_eq!(found("button[!disabled]"), ["cancel"]);
        assert_eq!(found("row[busy]"), ["row-0"]);
        assert_eq!(found("textinput[invalid]"), ["message"]);
        assert_eq!(found("row[current]"), ["Inbox"]);
        // Not current, and not something that can be: both off.
        assert_eq!(found("#sidebar > row[!current]"), ["Archive", "Sent"]);
    }

    #[test]
    fn skips_hidden_nodes_unless_asked() {
        assert_eq!(found("#sidebar > row"), ["Inbox", "Archive", "Sent"]);
        assert_eq!(found("#sidebar > row[hidden]"), ["Drafts"]);
        // Inside a hidden node is hidden too.
        assert!(found("#undo").is_empty());
        assert!(found("button \"Undo\"").is_empty());
        assert_eq!(found("#undo[hidden]"), ["undo"]);
        assert_eq!(found("[hidden]"), ["Drafts", "offstage", "undo"]);
        assert_eq!(found("button[!hidden]"), ["send", "cancel"]);
        // A hidden scope finds nothing for what's inside it either.
        assert!(found("button in #offstage").is_empty());
        assert_eq!(found("button in #offstage[hidden]"), Vec::<String>::new());
        assert_eq!(found("button[hidden] in #offstage[hidden]"), ["undo"]);
        // The next sibling skips hidden ones.
        assert_eq!(found("row \"Sent\" + row[hidden]"), ["Drafts"]);
        assert_eq!(found("#cancel + *"), Vec::<String>::new());
    }

    #[test]
    fn marks_nodes_scrolled_out_of_view_clipped() {
        assert_eq!(found("[clipped]"), ["row-3"]);
        assert_eq!(found("row[!clipped] in #inbox-list"), ["row-0", "row-1", "row-2"]);
        let tree = mail();
        let target = Target::Select(Selector::parse("#row-3").unwrap());
        assert!(tree.find(&target).is_ok());
        assert!(tree.find_shown(&target).unwrap_err().contains("out of the window's view"), "clipped");
        // Only a scroll area clips: the composer's frame doesn't.
        assert!(tree.find_shown(&Target::Id("cancel".into())).is_ok());
    }

    #[test]
    fn joins_nodes_by_where_they_are() {
        assert_eq!(found("row in #inbox-list"), ["row-0", "row-1", "row-2", "row-3"]);
        assert_eq!(found("image in #inbox-list"), ["unread-dot", "unread-dot"]);
        assert!(found("#inbox-list > image").is_empty());
        assert_eq!(found("#inbox-list > row > image"), ["unread-dot", "unread-dot"]);
        assert_eq!(found("label \"Message\" + textbox"), Vec::<String>::new());
        assert_eq!(found("label \"Message\" + textinput"), ["message"]);
        assert_eq!(found("#send + button"), ["cancel"]);
        assert_eq!(found("parent of #unread-dot"), ["row-0", "row-2"]);
        assert_eq!(found("parent of parent of #unread-dot"), ["inbox-list"]);
        assert_eq!(found("parent of #send"), ["composer"]);
        // `in` is looser than `>`, and reads right to left.
        assert_eq!(found("image in #window > #inbox-list"), ["unread-dot", "unread-dot"]);
        assert_eq!(found("image in row in #inbox-list"), ["unread-dot", "unread-dot"]);
        assert!(found("image in #sidebar").is_empty());
        assert_eq!(found("parent of image in #inbox-list"), ["row-0", "row-2"]);
    }

    #[test]
    fn filters_by_what_a_node_holds_and_is() {
        assert_eq!(found("row:has(#unread-dot)"), ["row-0", "row-2"]);
        assert_eq!(found("row :has(#unread-dot)"), ["row-0", "row-2"]);
        assert_eq!(found("*:has(> #unread-dot)"), ["row-0", "row-2"]);
        assert_eq!(found("#inbox-list:has(#unread-dot)"), ["inbox-list"]);
        assert!(found("#inbox-list:has(> #unread-dot)").is_empty());
        assert_eq!(found("row:not(:has(#unread-dot)) in #inbox-list"), ["row-1", "row-3"]);
        assert_eq!(found("button:not([enabled])"), ["send"]);
        assert_eq!(found("*:is(#send, #cancel)"), ["send", "cancel"]);
        assert_eq!(found("row:parent-is(#sidebar)"), ["Inbox", "Archive", "Sent"]);
        assert_eq!(found("*:parent-is(row \"Lunch?\")"), ["unread-dot"]);
    }

    #[test]
    fn a_spaced_filter_after_an_in_scope_applies_to_what_it_finds() {
        // The concept page's example: the first unread row of the inbox.
        assert_eq!(found("row in #inbox-list :has(#unread-dot) first"), ["row-0"]);
        assert_eq!(found("row in #inbox-list :has(#unread-dot) last"), ["row-2"]);
        // Written onto the scope, it narrows the scope.
        assert_eq!(found("row in #inbox-list:has(#unread-dot) first"), ["row-0"]);
        assert_eq!(found("row in #inbox-list:has(#unread-dot) last"), ["row-3"]);
        assert_eq!(found("row in #inbox-list \"Invoice 42\""), ["row-1"]);
        assert_eq!(found("row in #inbox-list [!clipped] last"), ["row-2"]);
        // A role's label stays with its role.
        assert_eq!(found("image in row \"Re: lunch\""), ["unread-dot"]);
        // Before an `in`, a spaced filter is the node's own.
        assert_eq!(found("row [selected] in #sidebar"), ["Inbox"]);
        // And it travels through nested scopes to the front.
        assert_eq!(found("image in row in #inbox-list :parent-is(row \"Re: lunch\")"), ["unread-dot"]);
        // `parent of` keeps its own.
        assert_eq!(found("parent of row [selected]"), ["sidebar"]);
    }

    #[test]
    fn picks_one_or_some_of_several() {
        assert_eq!(found("row in #inbox-list first"), ["row-0"]);
        assert_eq!(found("row in #inbox-list last"), ["row-3"]);
        assert_eq!(found("row in #inbox-list nth 2"), ["row-1"]);
        assert_eq!(found("row in #inbox-list nth-last 2"), ["row-2"]);
        assert!(found("row in #inbox-list nth 9").is_empty());
        assert!(found("row in #inbox-list nth-last 9").is_empty());
        assert_eq!(found("row in #inbox-list 2..3"), ["row-1", "row-2"]);
        assert_eq!(found("row in #inbox-list 3..9"), ["row-2", "row-3"]);
        assert_eq!(found("row in #inbox-list odd"), ["row-0", "row-2"]);
        assert_eq!(found("row in #inbox-list even"), ["row-1", "row-3"]);
        // Picks count in order, and a filter after a pick narrows it.
        assert_eq!(found("row in #inbox-list even last"), ["row-3"]);
        assert_eq!(found("row in #inbox-list first :has(#unread-dot)"), ["row-0"]);
        assert!(found("row in #inbox-list nth 2 :has(#unread-dot)").is_empty());
        // Nested selectors pick over the whole tree.
        assert_eq!(found("*:has(> row first)"), ["sidebar"]);
    }

    #[test]
    fn a_comma_matches_either() {
        assert_eq!(found("button \"OK\", button \"Cancel\""), ["cancel"]);
        assert_eq!(found("#cancel, #send"), ["send", "cancel"]);
        assert_eq!(found("#send, #send"), ["send"]);
        assert_eq!(found("row in #sidebar first, row in #inbox-list last"), ["Inbox", "row-3"]);
    }

    #[test]
    fn errors_say_where() {
        for (selector, column, wanted) in [
            ("", 1, "expected a node, not the end"),
            ("button \"Send", 8, "no closing quote"),
            ("button Send", 8, "`Send` can't go here: a label goes in quotes (\"Send\")"),
            ("[colour=\"red\"]", 2, "a node has no property `colour`; it has role, mac_role, id"),
            ("row[enabled=\"yes\"]", 13, "`enabled` is on or off"),
            ("row[selected~=\"x\"]", 15, "on or off"),
            ("row[width]", 5, "`width` is a number"),
            ("row[width=\"wide\"]", 11, "`width` is a number"),
            ("row[label=]", 11, "compares with quoted text"),
            ("row[label", 10, "after `label` comes ]"),
            ("row[label=\"x\"", 14, "the [ at column 4 has no ]"),
            ("row:hass(#x)", 4, "`:hass` isn't a filter"),
            ("row:has #x", 9, ":has takes a selector in parentheses"),
            ("row:has(#x", 8, "the ( at column 8 has no )"),
            ("row:has()", 9, "expected a node"),
            ("row in", 7, "expected a node, not the end"),
            ("row >", 6, "expected a node"),
            ("row ~ \"x\"", 5, "~ goes right before quoted text"),
            ("parent #x", 8, "`parent` goes with `of`"),
            ("row nth 0", 9, "nth takes a count from 1"),
            ("row nth-last x", 14, "nth-last takes a count"),
            ("row 0..2", 5, "a range counts from 1"),
            ("row 5..2", 5, "ends before it starts"),
            ("row 2", 5, "a pick is nth 2"),
            ("row /(/", 5, "the regex doesn't read"),
            ("row /x", 5, "no closing /"),
            ("row /x/g", 8, "`g` isn't a regex flag"),
            ("#", 1, "# needs an id"),
            ("row)", 4, "there's no ( for this )"),
            ("row; #x", 4, "`;` can't go in a selector"),
            ("row, ", 6, "expected a node"),
            ("\"a\\q\"", 3, "a \\ in quoted text"),
            ("first", 1, "expected a node, not `first`"),
            ("row first in #x", 11, "`in` can't go here"),
        ] {
            let error = error(selector);
            assert_eq!(error.column, column, "{selector}: {error}");
            assert!(error.message.contains(wanted), "{selector}: {error}");
        }
    }

    #[test]
    fn an_error_points_at_its_column() {
        let error = error("button \"Send");
        assert_eq!(error.to_string(), "the quoted text has no closing quote (column 8)");
        assert_eq!(error.pointed("button \"Send"), "button \"Send\n       ^ the quoted text has no closing quote");
        // Columns count characters, not bytes.
        assert_eq!(Selector::parse("\"café\" Send").unwrap_err().column, 8);
    }

    #[test]
    fn reads_a_selector_at_the_start_of_a_line() {
        let line = "label \"Sent\" within 3s";
        let (selector, rest) = Selector::parse_prefix(line).unwrap();
        assert_eq!(selector.as_str(), "label \"Sent\"");
        assert_eq!(&line[rest..], "within 3s");
        let line = "#unread-badge) == unread - 1";
        let (selector, rest) = Selector::parse_prefix(line).unwrap();
        assert_eq!((selector.as_str(), &line[rest..]), ("#unread-badge", ") == unread - 1"));
        let line = "row in #inbox-list :has(#unread-dot) first";
        let (selector, rest) = Selector::parse_prefix(line).unwrap();
        assert_eq!((selector.as_str(), rest), (line, line.len()));
        let line = "textbox \"Message\" is empty";
        assert_eq!(&line[Selector::parse_prefix(line).unwrap().1..], "is empty");
        // A bad token past the selector ends it; inside one it's an error.
        let line = "#x - 1";
        assert_eq!(&line[Selector::parse_prefix(line).unwrap().1..], "- 1");
        assert_eq!(Selector::parse_prefix("row:has(#x - 1)").unwrap_err().column, 12);
        assert!(Selector::parse_prefix(") == 1").is_err());
        assert!(Selector::parse("label \"Sent\" within 3s").is_err());
    }

    #[test]
    fn reads_and_writes_as_a_string() {
        let selector: Selector = serde_json::from_str(r##""row in #inbox-list first""##).unwrap();
        assert_eq!(serde_json::to_string(&selector).unwrap(), r##""row in #inbox-list first""##);
        assert_eq!(selector, "row in #inbox-list first".parse().unwrap());
        let error = serde_json::from_str::<Selector>(r#""row[colour]""#).unwrap_err().to_string();
        assert!(error.contains("selector \"row[colour]\": a node has no property `colour`"), "{error}");
        assert!(error.contains("(column 5)"), "{error}");
    }

    #[test]
    fn a_steps_target_maps_onto_a_selector() {
        let tree = mail();
        let target = |json: &str| -> Target { serde_json::from_str(json).unwrap() };
        for (json, wanted) in [
            (r#""send""#, "send"),
            (r#"{"role": "button", "label": "Cancel"}"#, "cancel"),
            (r#"{"role": "text field", "label": "Message"}"#, "message"),
            (r#"{"id": "row-1", "role": "AXRow"}"#, "row-1"),
            (r##"{"select": "row in #inbox-list :has(#unread-dot) last"}"##, "row-2"),
        ] {
            let target = target(json);
            assert_eq!(tree.find(&target).unwrap().id.as_deref(), Some(wanted), "{json}");
        }
        // The old forms keep skipping nothing they used to find, and an id
        // stays exact.
        assert_eq!(tree.count(&target(r#"{"label": "Message"}"#)), 2);
        assert_eq!(tree.count(&target(r#""row""#)), 0);
        assert_eq!(tree.count(&target(r#"{"role": "row"}"#)), 7);
        // A selector target writes back as it was read.
        let select = target(r##"{"select": "#send"}"##);
        assert_eq!(serde_json::to_string(&select).unwrap(), r##"{"select":"#send"}"##);
        assert_eq!(select.describe(), "#send");
        let ambiguous = tree.find(&target(r##"{"select": "row in #inbox-list"}"##)).unwrap_err();
        assert!(ambiguous.starts_with("4 nodes are row in #inbox-list: Row \"Lunch?\""), "{ambiguous}");
        let error = serde_json::from_str::<Target>(r#"{"select": "button \"Send"}"#).unwrap_err().to_string();
        assert!(error.contains("no closing quote (column 8)"), "{error}");
    }

    #[test]
    fn a_selector_goes_inside_another() {
        let inside = |selector: &str, root: &str| {
            let root = Selector::parse(root).unwrap();
            Selector::parse(selector).unwrap().inside(&root).unwrap().as_str().to_owned()
        };
        assert_eq!(inside("button \"Send\"", "#composer"), "button \"Send\" in #composer");
        assert_eq!(inside("  row last", "#inbox-list"), "row in #inbox-list last");
        assert_eq!(inside("row in #inbox-list, button", "window"), "row in #inbox-list in window, button in window");
        assert_eq!(inside("row", "#a, #b"), "row in *:is(#a, #b)");
        assert_eq!(inside("row", "group first"), "row in *:is(group first)");
        // The picks count what's inside the root, not the whole tree.
        assert_eq!(found(&inside("row first", "#inbox-list")), found("row in #inbox-list first"));
        assert_eq!(found(&inside("button", "#composer")), ["send", "cancel"]);
        let (prefix, _) = Selector::parse_prefix(" row nth 2 within 3s").unwrap();
        let root = Selector::parse("#inbox-list").unwrap();
        assert_eq!(prefix.inside(&root).unwrap().as_str(), "row in #inbox-list nth 2");
    }
}
