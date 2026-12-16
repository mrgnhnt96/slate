//! Reading one line of a `.slate` file: its words, quoted text, numbers,
//! durations and selectors, each problem with its column.

use std::rc::Rc;

use crate::select::Selector;
use crate::tree::{Query, Target};

use super::Error;
use super::defs::Refs;

/// Where a line's code ends: before a `//` comment, outside quoted text
/// and regexes.
pub(super) fn code_end(line: &str) -> usize {
    let mut chars = line.char_indices().peekable();
    // Whether the character before ends a word, as in `zone Europe/Berlin`.
    let mut worded = false;
    while let Some((at, c)) = chars.next() {
        let after_word = std::mem::replace(&mut worded, c.is_alphanumeric() || c == '_');
        match c {
            '/' if chars.peek().is_some_and(|(_, next)| *next == '/') => return at,
            // Nor does one straight after a word.
            '/' if after_word => {}
            // `a / b` divides: a regex's opening `/` has no space after it.
            '/' if chars.peek().is_some_and(|(_, next)| next.is_whitespace()) => {}
            '"' | '/' => {
                // Quoted text or a regex, to its closing mark.
                while let Some((_, inner)) = chars.next() {
                    match inner {
                        '\\' => {
                            chars.next();
                        }
                        inner if inner == c => break,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    line.len()
}

/// A place in one line, reading forward.
pub(super) struct Cursor<'a> {
    /// The whole line, for pointing at a column.
    source: &'a str,
    /// The line up to its comment, without the space at its end.
    text: &'a str,
    pos: usize,
    line: usize,
    /// The screens and aliases a selector may name.
    refs: Rc<Refs>,
}

impl<'a> Cursor<'a> {
    #[cfg(test)]
    pub fn new(line: usize, source: &'a str) -> Self {
        Self::with_refs(line, source, Rc::default())
    }

    pub fn with_refs(line: usize, source: &'a str, refs: Rc<Refs>) -> Self {
        let text = source[..code_end(source)].trim_end();
        Self { source, text, pos: 0, line, refs }
    }

    /// Takes a `timeout 2s` off the end of the line, giving the time and
    /// where it starts. Quoted text that ends that way stays as it is.
    pub fn timeout_suffix(&mut self) -> Result<Option<(usize, u64)>, Error> {
        let Some(at) = self.text.rfind(" timeout ") else {
            return Ok(None);
        };
        let time = self.text[at + " timeout ".len()..].trim();
        if time.is_empty() || !time.starts_with(|c: char| c.is_ascii_digit()) || time.contains(['"', '/', ' ']) {
            return Ok(None);
        }
        let start = self.pos;
        self.pos = at;
        self.expect("timeout")?;
        let ms = self.duration("a step's timeout")?;
        self.end()?;
        let at = at + 1;
        self.text = self.text[..at].trim_end();
        self.pos = start;
        Ok(Some((at, ms)))
    }

    /// Takes the `{` off the end of the line, if it's there, so what goes
    /// before it reads to the end: `for row in find row {` is no record.
    pub fn cut_brace(&mut self) -> bool {
        match self.text.trim_end().strip_suffix('{') {
            Some(before) => {
                self.text = before.trim_end();
                true
            }
            None => false,
        }
    }

    /// The line's code, comments and space left out.
    pub fn code(&self) -> &'a str {
        self.text.trim_start()
    }

    pub fn line(&self) -> usize {
        self.line
    }

    pub fn skip_space(&mut self) {
        let rest = &self.text[self.pos..];
        self.pos += rest.len() - rest.trim_start().len();
    }

    pub fn at_end(&mut self) -> bool {
        self.skip_space();
        self.pos == self.text.len()
    }

    /// Where the next thing starts, as a byte offset.
    pub fn here(&mut self) -> usize {
        self.skip_space();
        self.pos
    }

    /// The line's code from `from`, a place `here` gave, to where it's read to.
    pub fn since(&self, from: usize) -> &'a str {
        &self.text[from.min(self.pos)..self.pos]
    }

    fn rest(&self) -> &'a str {
        &self.text[self.pos..]
    }

    /// The column of a byte offset, counting characters from 1.
    fn column(&self, at: usize) -> usize {
        self.source[..at].chars().count() + 1
    }

    pub fn error_at(&self, at: usize, message: impl Into<String>) -> Error {
        Error { line: self.line, column: self.column(at), message: message.into(), source: self.source.to_owned() }
    }

    /// A problem with what comes next.
    pub fn error(&mut self, message: impl Into<String>) -> Error {
        let at = self.here();
        self.error_at(at, message)
    }

    /// What comes next, for a message: a word, or the next few characters.
    fn next_shown(&mut self) -> String {
        self.skip_space();
        let rest = self.rest();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let shown: String = rest[..end].chars().take(24).collect();
        if shown.is_empty() { "the end of the line".into() } else { format!("`{shown}`") }
    }

    /// Expected `what` and found something else.
    pub fn expected(&mut self, what: &str) -> Error {
        let found = self.next_shown();
        self.error(format!("expected {what}, not {found}"))
    }

    /// The line is done.
    pub fn end(&mut self) -> Result<(), Error> {
        if self.at_end() { Ok(()) } else { Err(self.expected("the end of the line")) }
    }

    /// The next word, letters, digits and `_`, without taking it.
    pub fn peek_word(&mut self) -> Option<&'a str> {
        self.skip_space();
        let rest = self.rest();
        if !rest.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return None;
        }
        let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
        Some(&rest[..end])
    }

    /// Takes `word` when it comes next, as a whole word.
    pub fn eat(&mut self, word: &str) -> bool {
        if self.peek_word() == Some(word) {
            self.pos += word.len();
            true
        } else {
            false
        }
    }

    pub fn expect(&mut self, word: &str) -> Result<(), Error> {
        if self.eat(word) { Ok(()) } else { Err(self.expected(&format!("`{word}`"))) }
    }

    /// Takes a word, whatever it is.
    pub fn word(&mut self, what: &str) -> Result<&'a str, Error> {
        let word = self.peek_word().ok_or_else(|| self.expected(what))?;
        self.pos += word.len();
        Ok(word)
    }

    /// Whether a mark comes next, after any space, without taking it.
    pub fn peek_mark(&mut self, mark: &str) -> bool {
        self.skip_space();
        self.rest().starts_with(mark)
    }

    /// Whether a mark comes straight next, with no space before it.
    pub fn next_is(&self, mark: &str) -> bool {
        self.rest().starts_with(mark)
    }

    /// Takes a mark, like `,`, `(` or `==`, when it comes next.
    pub fn eat_mark(&mut self, mark: &str) -> bool {
        self.skip_space();
        if self.rest().starts_with(mark) {
            self.pos += mark.len();
            true
        } else {
            false
        }
    }

    pub fn expect_mark(&mut self, mark: &str) -> Result<(), Error> {
        if self.eat_mark(mark) { Ok(()) } else { Err(self.expected(&format!("`{mark}`"))) }
    }

    /// The next run of characters up to a space, such as a key or `800x500`.
    pub fn chunk(&mut self, what: &str) -> Result<(usize, &'a str), Error> {
        let at = self.here();
        let rest = self.rest();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        if end == 0 {
            return Err(self.expected(what));
        }
        self.pos += end;
        Ok((at, &rest[..end]))
    }

    /// A tag's name, straight after its `@`.
    pub fn tag(&mut self) -> Option<&'a str> {
        let rest = self.rest();
        let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).unwrap_or(rest.len());
        self.pos += end;
        (end > 0).then(|| &rest[..end])
    }

    /// Whether a place comes next rather than keys, for `press`: a node by
    /// its id, a label in quotes, a property in brackets, `*`, `parent of`,
    /// `at x, y` or `x, y`, or a screen or alias this file defines.
    pub fn place_next(&mut self) -> bool {
        self.skip_space();
        let rest = self.rest();
        let numbers = rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-');
        let word = rest.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')).next().unwrap_or("");
        let joined = &rest[word.len()..];
        let after = joined.trim_start();
        // `[label=…]` or `row:has(…)`, not a key like cmd-[ or shift-;.
        let filter = |text: &str| {
            text.strip_prefix(['[', ':']).is_some_and(|text| text.starts_with(|c: char| c.is_alphabetic() || c == '!'))
        };
        rest.starts_with(['#', '*'])
            || rest.contains('"')
            || (!word.ends_with('-') && filter(joined))
            || (numbers.len() < rest.len() && numbers.trim_start().starts_with(','))
            || (word == "at" && after.starts_with(|c: char| c.is_ascii_digit() || c == '-'))
            || (word == "parent" && after.starts_with("of"))
            || self.refs.get(word).is_some()
    }

    /// Goes back to where [`Cursor::here`] said.
    pub fn rewind(&mut self, at: usize) {
        self.pos = at;
    }

    /// Everything left on the line.
    pub fn remainder(&mut self) -> (usize, &'a str) {
        let at = self.here();
        self.pos = self.text.len();
        (at, &self.text[at..])
    }

    /// Quoted text: `"..."` with JSON's escapes.
    pub fn string(&mut self, what: &str) -> Result<String, Error> {
        let start = self.here();
        let mut chars = self.rest().char_indices();
        if !matches!(chars.next(), Some((_, '"'))) {
            return Err(self.expected(what));
        }
        let mut text = String::new();
        loop {
            let Some((at, c)) = chars.next() else {
                return Err(self.error_at(start, "this quoted text has no closing \""));
            };
            match c {
                '"' => {
                    self.pos += at + 1;
                    return Ok(text);
                }
                '\\' => {
                    let escape_at = self.pos + at;
                    let bad = || {
                        self.error_at(escape_at, r#"a \ in quoted text goes before ", \, /, n, t, r, b, f or uXXXX"#)
                    };
                    match chars.next().map(|(_, c)| c) {
                        Some('"') => text.push('"'),
                        Some('\\') => text.push('\\'),
                        Some('/') => text.push('/'),
                        Some('n') => text.push('\n'),
                        Some('t') => text.push('\t'),
                        Some('r') => text.push('\r'),
                        Some('b') => text.push('\u{8}'),
                        Some('f') => text.push('\u{c}'),
                        Some('u') => {
                            let hex: String = (0..4).filter_map(|_| chars.next().map(|(_, c)| c)).collect();
                            let code = u32::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 4);
                            text.push(code.and_then(char::from_u32).ok_or_else(bad)?);
                        }
                        _ => return Err(bad()),
                    }
                }
                c => text.push(c),
            }
        }
    }

    /// Whether a number comes next.
    pub fn peek_number(&mut self) -> bool {
        self.skip_space();
        let rest = self.rest();
        rest.starts_with(|c: char| c.is_ascii_digit())
            || (rest.starts_with('-') && rest[1..].starts_with(|c: char| c.is_ascii_digit()))
    }

    /// A number's text, like `-12.5`, and where it starts.
    fn number_text(&mut self, what: &str) -> Result<(usize, &'a str), Error> {
        if !self.peek_number() {
            return Err(self.expected(what));
        }
        let at = self.pos;
        let rest = self.rest();
        let mut end = usize::from(rest.starts_with('-'));
        end += rest[end..].find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len() - end);
        if rest[end..].starts_with('.') && rest[end + 1..].starts_with(|c: char| c.is_ascii_digit()) {
            end += 1;
            end += rest[end..].find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len() - end);
        }
        self.pos += end;
        Ok((at, &rest[..end]))
    }

    pub fn number(&mut self, what: &str) -> Result<f64, Error> {
        let (at, text) = self.number_text(what)?;
        text.parse().map_err(|_| self.error_at(at, format!("{text} isn't a number")))
    }

    /// A whole number, 0 or more.
    pub fn count(&mut self, what: &str) -> Result<usize, Error> {
        let (at, text) = self.number_text(what)?;
        text.parse().map_err(|_| self.error_at(at, format!("{what} is a whole number, 0 or more, not {text}")))
    }

    /// A number straight followed by `%`.
    pub fn percent(&mut self, what: &str) -> Result<f32, Error> {
        let (at, text) = self.number_text(what)?;
        if !self.rest().starts_with('%') {
            return Err(self.error_at(at, format!("{what} is in percent, like {text}%")));
        }
        self.pos += 1;
        text.parse().map_err(|_| self.error_at(at, format!("{text} isn't a number")))
    }

    /// Takes a unit straight after a number (`d` in `3d`) when it is one of
    /// `units`, a whole word, giving its scale.
    pub fn unit_after(&mut self, units: &[(&str, i64)]) -> Option<i64> {
        let rest = self.rest();
        let end = rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len());
        let (_, scale) = units.iter().find(|(unit, _)| *unit == &rest[..end])?;
        self.pos += end;
        Some(*scale)
    }

    /// A time straight followed by its unit: `300ms`, `2s`, `1.5s`, as
    /// milliseconds.
    pub fn duration(&mut self, what: &str) -> Result<u64, Error> {
        let (at, text) = self.number_text(what)?;
        let number: f64 = text.parse().map_err(|_| self.error_at(at, format!("{text} isn't a number")))?;
        let scale = if self.rest().starts_with("ms") {
            self.pos += 2;
            1.
        } else if self.rest().starts_with('s') {
            self.pos += 1;
            1000.
        } else {
            return Err(self.error_at(at, format!("{what} needs its unit, like {text}ms or {text}s")));
        };
        if self.rest().starts_with(|c: char| c.is_alphanumeric()) {
            return Err(self.error_at(at, format!("{what} is in ms or s, like 300ms or 2s")));
        }
        let ms = number * scale;
        if ms < 0. || ms.fract() != 0. {
            return Err(self.error_at(at, format!("{what} is whole milliseconds, 0 or more")));
        }
        Ok(ms as u64)
    }

    /// A regex, `/pattern/flags`, as a pattern with its flags inside it.
    pub fn regex(&mut self, what: &str) -> Result<String, Error> {
        let start = self.here();
        let mut chars = self.rest().char_indices();
        if !matches!(chars.next(), Some((_, '/'))) {
            return Err(self.expected(what));
        }
        let mut pattern = String::new();
        loop {
            match chars.next() {
                None => return Err(self.error_at(start, "this regex has no closing /")),
                Some((at, '/')) => {
                    self.pos += at + 1;
                    break;
                }
                // `\/` is a slash; any other escape is the regex's.
                Some((_, '\\')) => match chars.next() {
                    Some((_, '/')) => pattern.push('/'),
                    Some((_, c)) => {
                        pattern.push('\\');
                        pattern.push(c);
                    }
                    None => return Err(self.error_at(start, "this regex has no closing /")),
                },
                Some((_, c)) => pattern.push(c),
            }
        }
        let rest = self.rest();
        let end = rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len());
        let flags = &rest[..end];
        if let Some(bad) = flags.chars().find(|c| !"imsx".contains(*c)) {
            return Err(self.error_at(self.pos, format!("a regex's flags are i, m, s and x, not {bad}")));
        }
        self.pos += end;
        Ok(if flags.is_empty() { pattern } else { format!("(?{flags}){pattern}") })
    }

    /// A selector, as the target a step takes: an id alone or a role and
    /// label alone go as those, so an app's server takes them anywhere.
    pub fn target(&mut self) -> Result<Target, Error> {
        let selector = self.selector()?;
        Ok(plain(&selector).unwrap_or(Target::Select(selector)))
    }

    /// A selector, the screens and aliases it names put in.
    pub fn selector(&mut self) -> Result<Selector, Error> {
        let start = self.here();
        if self.at_end() {
            return Err(self.expected("a selector, like #send or button \"Send\""));
        }
        let expanded = self.refs.expand(self.rest()).map_err(|(at, message)| self.error_at(start + at, message))?;
        let Some(expanded) = expanded else {
            let (selector, end) = Selector::parse_prefix(self.rest()).map_err(|error| {
                let at =
                    self.rest().char_indices().nth(error.column - 1).map_or(self.text.len(), |(at, _)| self.pos + at);
                self.error_at(at, error.message)
            })?;
            self.pos = start + end;
            return Ok(selector);
        };
        self.refs.note(self.line, &expanded.used);
        // Its columns are the text's with the names put in: a problem
        // points at the selector's start.
        let (selector, end) = Selector::parse_prefix(&expanded.text)
            .map_err(|error| self.error_at(start, format!("{} (in {})", error.message, expanded.text.trim())))?;
        self.pos = start + expanded.original(end);
        Ok(expanded.whole(selector))
    }
}

/// The plain target a selector says, when it's only an id, a label or a
/// role and label. They find the same nodes as the selector does.
fn plain(selector: &Selector) -> Option<Target> {
    let text = selector.as_str().trim();
    if let Some(id) = text.strip_prefix('#') {
        let plain = !id.is_empty() && id.chars().all(|c| !c.is_whitespace() && !"[]():,>+\"#=".contains(c));
        return plain.then(|| Target::Id(id.to_owned()));
    }
    let (role, label) = match text.find('"') {
        Some(0) => (None, text),
        Some(at) => {
            let role = text[..at].trim_end();
            if role.is_empty() || !role.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
                return None;
            }
            (Some(role.to_owned()), &text[at..])
        }
        None => return None,
    };
    // One quoted label with nothing to unescape, and nothing after it.
    let inner = label.strip_prefix('"')?.strip_suffix('"')?;
    if inner.contains(['"', '\\']) {
        return None;
    }
    Some(Target::Match(Query { id: None, role, label: Some(inner.to_owned()) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_where_a_comment_starts() {
        assert_eq!(code_end("click #send // the button"), 12);
        assert_eq!(code_end(r#"type "a // b" // typed"#), 14);
        assert_eq!(code_end(r#"expect text(#x) matches /a\/b/ // c"#), 31);
        assert_eq!(code_end("// all of it"), 0);
        assert_eq!(code_end("no comment"), 10);
        assert_eq!(code_end("let half = total / 2 // half"), 21);
    }

    #[test]
    fn reads_quoted_text_numbers_and_durations() {
        let mut cursor = Cursor::new(1, r#""a \"b\" é\n" 12.5 -3 300ms 2s 1.5s"#);
        assert_eq!(cursor.string("text").unwrap(), "a \"b\" é\n");
        assert_eq!(cursor.number("n").unwrap(), 12.5);
        assert_eq!(cursor.number("n").unwrap(), -3.);
        assert_eq!(cursor.duration("d").unwrap(), 300);
        assert_eq!(cursor.duration("d").unwrap(), 2000);
        assert_eq!(cursor.duration("d").unwrap(), 1500);
        assert!(cursor.at_end());
        let error = Cursor::new(3, "wait 300").duration_after("wait");
        assert_eq!((error.line, error.column), (3, 6));
        assert!(error.message.contains("300ms or 300s"), "{}", error.message);
        let error = Cursor::new(1, r#""open"#).string("text").unwrap_err();
        assert_eq!(error.column, 1);
    }

    #[test]
    fn plain_selectors_go_as_ids_and_queries() {
        let target = |text: &str| Cursor::new(1, text).target().unwrap();
        assert_eq!(target("#send"), Target::Id("send".into()));
        assert_eq!(
            target(r#"button "Send""#),
            Target::Match(Query { id: None, role: Some("button".into()), label: Some("Send".into()) })
        );
        assert_eq!(target(r#""Sent""#), Target::Match(Query { id: None, role: None, label: Some("Sent".into()) }));
        assert!(matches!(target("#send first"), Target::Select(_)));
        assert!(matches!(target(r#"button ~"send""#), Target::Select(_)));
        assert!(matches!(target(r#"button "a\"b""#), Target::Select(_)));
        assert!(matches!(target("row in #list"), Target::Select(_)));
    }

    #[test]
    fn a_selector_stops_where_the_step_goes_on_and_errors_point_into_the_line() {
        let mut cursor = Cursor::new(1, r#"wait for label "Sent" within 3s"#);
        cursor.expect("wait").unwrap();
        cursor.expect("for").unwrap();
        cursor.target().unwrap();
        cursor.expect("within").unwrap();
        assert_eq!(cursor.duration("t").unwrap(), 3000);
        let mut cursor = Cursor::new(1, "click row:has(#x - 1)");
        cursor.expect("click").unwrap();
        let error = cursor.target().unwrap_err();
        assert_eq!(error.column, 18, "{}", error.message);
    }

    impl Cursor<'_> {
        fn duration_after(mut self, word: &str) -> Error {
            self.expect(word).unwrap();
            self.duration("a wait").unwrap_err()
        }
    }
}
