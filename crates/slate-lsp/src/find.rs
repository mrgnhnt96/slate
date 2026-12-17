//! Which selector a place on a line is in. A test's line writes its
//! selector inline (`wait for #sent within 3s`), so this reads one from
//! each place one could start, the way the parser does, skipping the
//! language's own words and the test's variables, and takes the first that
//! reaches the place.

use std::collections::{BTreeMap, BTreeSet};

use slate::select::Selector;

use crate::scan;
use crate::text;

/// Words that are the language's, not a selector's start.
const WORDS: &[&str] = &[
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
    "press",
    "release",
    "tap",
    "like",
    "finger",
    "os",
    "focus",
    "type",
    "into",
    "clear",
    "set",
    "to",
    "choose",
    "from",
    "scroll",
    "until",
    "by",
    "drag",
    "over",
    "drop",
    "on",
    "resize",
    "wait",
    "for",
    "window",
    "close",
    "within",
    "shows",
    "expect",
    "assume",
    "is",
    "not",
    "shot",
    "tree",
    "menus",
    "compare",
    "of",
    "tolerance",
    "allow",
    "mask",
    "record",
    "as",
    "stop",
    "settle",
    "off",
    "with",
    "at",
    "timeout",
    "retry",
    "times",
    "precondition",
    "check",
    "accessibility",
    "skip",
    "setup",
    "if",
    "else",
    "return",
    "error",
    "in",
    "find",
    "random",
    "now",
    "uuid",
    "date",
    "email",
    "digits",
    "format",
    "between",
    "shell",
    "json",
    "csv",
    "log",
    "save",
    "file",
    "env",
    "http",
    "get",
    "post",
    "put",
    "patch",
    "delete",
    "headers",
    "body",
    "contains",
    "starts",
    "matches",
    "and",
    "test",
    "app",
    "fn",
    "screen",
    "alias",
    "import",
    "run",
    "size",
    "port",
    "shown",
    "reuse",
    "env",
    "up",
    "down",
    "top",
    "bottom",
    "left",
    "true",
    "false",
    "empty",
    "enabled",
    "disabled",
    "focused",
    "checked",
    "selected",
    "visible",
    "hidden",
    "gif",
    "mp4",
    "lines",
    "filter",
    "sort",
    "map",
    "capture",
    "trim",
    "upper",
    "lower",
    "replace",
    "desc",
    "it",
    "first",
    "last",
    "null",
    "keys",
    "values",
    "has",
    "join",
    "split",
    "unique",
    "sum",
    "min",
    "max",
    "round",
    "length",
    "flatten",
];

/// A selector on a line.
#[derive(Debug)]
pub struct Found {
    /// Its bytes on the line, as written.
    pub start: usize,
    pub end: usize,
    /// It read, the names in it put in.
    pub selector: Selector,
}

/// The selector `byte` of `line` is in. `names` are the file's screens,
/// fields and aliases; `vars` the names its lines `let`, loop over or take
/// as parameters.
pub fn selector_at(
    line: &str,
    byte: usize,
    names: &BTreeMap<String, String>,
    vars: &BTreeSet<String>,
) -> Option<Found> {
    let end = text::code_end(line);
    if byte > end {
        return None;
    }
    let expanded = scan::expand_mapped(&line[..end], names);
    let code = expanded.text.as_str();
    let lead = code.len() - code.trim_start().len();
    for start in starts(code) {
        // The verb opens the line: `menu "View"` is a step, not a role.
        if start == lead {
            continue;
        }
        let rest = &code[start..];
        if let Some(word) = leading_word(rest) {
            let called = rest[word.len()..].starts_with('(');
            if WORDS.contains(&word) || vars.contains(word) || called {
                continue;
            }
        }
        let Ok((selector, length)) = Selector::parse_prefix(rest) else {
            continue;
        };
        let length = rest[..length].trim_end().len();
        if length == 0 {
            continue;
        }
        let (from, to) = (expanded.original(start), expanded.original(start + length));
        if from <= byte && byte <= to {
            return Some(Found { start: from, end: to, selector });
        }
    }
    None
}

/// Where a selector could start: after a space, `(` or `,`, outside quotes,
/// at a character that can open one.
fn starts(code: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let (mut quoted, mut escaped) = (false, false);
    let mut previous = None;
    for (at, c) in code.char_indices() {
        if quoted {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => {}
            }
            previous = Some(c);
            continue;
        }
        let boundary =
            previous.is_none_or(|previous: char| previous.is_whitespace() || previous == '(' || previous == ',');
        if boundary && (c.is_alphabetic() || c == '#' || c == '[' || c == '*' || c == ':' || c == '_') {
            found.push(at);
        }
        if c == '"' {
            quoted = true;
        }
        previous = Some(c);
    }
    found
}

fn leading_word(text: &str) -> Option<&str> {
    let end = text.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')).unwrap_or(text.len());
    (end > 0).then(|| &text[..end])
}

/// The names a file's lines take values into: `let name`, `for name in`,
/// and functions' parameters.
pub fn variables(source: &str, outline: &scan::Outline) -> BTreeSet<String> {
    let mut found: BTreeSet<String> = outline.all().iter().flat_map(|symbol| symbol.params.iter().cloned()).collect();
    for line in source.lines() {
        let (_, code) = text::code(line);
        let mut words = code.split_whitespace();
        if let (Some("let" | "for"), Some(name)) = (words.next(), words.next()) {
            found.insert(name.trim_end_matches('=').to_owned());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(line: &str, at: &str) -> Option<String> {
        let names = BTreeMap::from([
            ("inbox".to_owned(), "#inbox".to_owned()),
            ("inbox.compose".to_owned(), r#"button "Compose" in #inbox"#.to_owned()),
        ]);
        let vars = BTreeSet::from(["who".to_owned(), "rows".to_owned()]);
        let byte = line.find(at).unwrap();
        selector_at(line, byte, &names, &vars).map(|found| {
            assert!(found.start <= byte && byte <= found.end);
            format!("{} = {}", &line[found.start..found.end], found.selector)
        })
    }

    #[test]
    fn it_finds_the_selector_a_place_is_in() {
        assert_eq!(found("  click #send at 30%", "send").unwrap(), "#send = #send");
        assert_eq!(found("  click #send at 30%", "30").as_deref(), None);
        assert_eq!(found("wait for #sent within 3s", "#sent").unwrap(), "#sent = #sent");
        assert_eq!(found("type \"hi\" into #message", "message").unwrap(), "#message = #message");
        assert_eq!(found("type \"hi\" into #message", "hi"), None);
        assert_eq!(found("drag #chip to #bin", "bin").unwrap(), "#bin = #bin");
        assert_eq!(found("drag #chip to #bin", "chip").unwrap(), "#chip = #chip");
        assert_eq!(
            found(r#"tap button "Send" in #toolbar first"#, "toolbar").unwrap(),
            r#"button "Send" in #toolbar first = button "Send" in #toolbar first"#
        );
        assert_eq!(found("expect count(row in #rows) >= 20", "#rows").unwrap(), "row in #rows = row in #rows");
        assert_eq!(found("expect count(row in #rows) >= 20", "count"), None);
        assert_eq!(
            found(r#"let rows = count([id^="row-"] in #rows)"#, "id^").unwrap(),
            r#"[id^="row-"] in #rows = [id^="row-"] in #rows"#
        );
        assert_eq!(found("expect rows == 24", "rows"), None);
        assert_eq!(found("menu \"View > Hide\"", "View"), None);
        assert_eq!(found("tap #x // tap #y", "#y"), None);
        assert_eq!(found("  if #banner is visible within 2s {", "banner").unwrap(), "#banner = #banner");
        assert_eq!(found("  } else if count(row in #rows) > 2 {", "#rows").unwrap(), "row in #rows = row in #rows");
        assert_eq!(found("  } else {", "else"), None);
        assert_eq!(found("  tap #allow like a finger", "allow").unwrap(), "#allow = #allow");
        for word in ["like", "a", "finger"] {
            assert_eq!(found("  tap #allow like a finger", word), None, "{word}");
        }
        assert_eq!(found("  tap os \"Allow\"", "os"), None);
    }

    #[test]
    fn a_request_s_words_are_not_selectors() {
        let line = r#"  let r = http post "https://api.test" headers { Accept: "x" } body user timeout 5s"#;
        for word in ["post", "api.test", "headers", "Accept", "body"] {
            assert_eq!(found(line, word), None, "{word}");
        }
    }

    #[test]
    fn names_count_as_the_selectors_they_stand_for() {
        assert_eq!(
            found("type who into inbox.compose", "compose").unwrap(),
            r#"inbox.compose = *:is(button "Compose" in #inbox)"#
        );
        assert_eq!(found("type who into inbox.compose", "who"), None);
        assert_eq!(found("expect row in inbox", "row").unwrap(), "row in inbox = row in *:is(#inbox)");
    }

    #[test]
    fn variables_are_lets_loops_and_parameters() {
        let source = "fn f(a, b = 2) {\n  let c = 1\n  for d in 1..2 {\n  }\n}\n";
        let outline = scan::Outline::read(source);
        assert_eq!(variables(source, &outline).into_iter().collect::<Vec<_>>(), ["a", "b", "c", "d"]);
    }
}
