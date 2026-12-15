//! What a `.slate` file defines and where: its app block, tests, functions,
//! screens with their fields, and aliases. Read line by line without the
//! parser, so a file still being typed, with problems in it, has an outline,
//! completions and definitions.

use std::collections::BTreeMap;

use slate::select::Selector;

use crate::text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    App,
    Test,
    Function,
    Screen,
    /// A screen's field.
    Field,
    Alias,
}

/// One thing the file defines.
#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    pub kind: Kind,
    /// As its line writes it: `compose` for a field, a test's name.
    pub name: String,
    /// What a line calls it: `inbox.compose` for a field of `inbox`.
    pub path: String,
    /// From 0.
    pub line: usize,
    /// The bytes of its name on its line.
    pub name_range: (usize, usize),
    /// Its block's last line; its own line when it has no block.
    pub end_line: usize,
    /// Its selector as written, a function's parameters, a test's tags.
    pub detail: String,
    /// The whole selector it stands for, names put in; a field's is found
    /// inside its screen. None when it doesn't read.
    pub selector: Option<String>,
    /// A function's parameters, without their defaults.
    pub params: Vec<String>,
    pub children: Vec<Symbol>,
}

/// The file's symbols, top level first, a screen's fields inside it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outline {
    pub symbols: Vec<Symbol>,
}

impl Outline {
    pub fn read(source: &str) -> Self {
        let lines: Vec<&str> = source.lines().collect();
        let mut reader = Reader { lines: &lines, at: 0, names: BTreeMap::new() };
        let mut symbols = Vec::new();
        while reader.at < lines.len() {
            let line = reader.at;
            reader.at += 1;
            let (start, code) = text::code(lines[line]);
            if code.is_empty() {
                continue;
            }
            let word = code.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default();
            let read = match word {
                "test" => reader.test(line, start, code),
                "fn" => reader.function(line, start, code),
                "app" => reader.app(line, start, code),
                "screen" => reader.screen(line, start, code),
                "alias" => reader.alias(line, start, code),
                _ => Vec::new(),
            };
            symbols.extend(read);
        }
        Self { symbols }
    }

    /// Every symbol, fields too.
    pub fn all(&self) -> Vec<&Symbol> {
        fn walk<'a>(symbols: &'a [Symbol], found: &mut Vec<&'a Symbol>) {
            for symbol in symbols {
                found.push(symbol);
                walk(&symbol.children, found);
            }
        }
        let mut found = Vec::new();
        walk(&self.symbols, &mut found);
        found
    }

    /// What a line can call by name: functions, screens, fields and aliases.
    pub fn named(&self, path: &str) -> Option<&Symbol> {
        self.all()
            .into_iter()
            .find(|symbol| symbol.kind != Kind::Test && symbol.kind != Kind::App && symbol.path == path)
    }

    /// The selectors screens, fields and aliases stand for, by name.
    pub fn selectors(&self) -> BTreeMap<String, String> {
        self.all().into_iter().filter_map(|symbol| Some((symbol.path.clone(), symbol.selector.clone()?))).collect()
    }

    /// The innermost block `line` (from 0) is inside, past its first line.
    pub fn block_at(&self, line: usize) -> Option<&Symbol> {
        self.all().into_iter().rfind(|symbol| symbol.line < line && line <= symbol.end_line)
    }
}

struct Reader<'a> {
    lines: &'a [&'a str],
    /// The next line to read.
    at: usize,
    /// Selectors so far, for later definitions to use.
    names: BTreeMap<String, String>,
}

impl Reader<'_> {
    /// The last line of the block that opened on the line before `self.at`,
    /// with the reader moved past it. A block's `}` is on its own line.
    fn close(&mut self) -> usize {
        let mut depth = 0;
        while self.at < self.lines.len() {
            let line = self.at;
            self.at += 1;
            let (_, code) = text::code(self.lines[line]);
            if code == "}" {
                if depth == 0 {
                    return line;
                }
                depth -= 1;
            } else if code.ends_with('{') && !code.starts_with('}') {
                // `} else {` closes one block and opens the next.
                depth += 1;
            }
        }
        self.lines.len().saturating_sub(1)
    }

    fn symbol(&self, kind: Kind, line: usize, name: (usize, usize), detail: String) -> Symbol {
        let name_text = self.lines[line][name.0..name.1].to_owned();
        Symbol {
            kind,
            path: name_text.clone(),
            name: name_text,
            line,
            name_range: name,
            end_line: line,
            detail,
            selector: None,
            params: Vec::new(),
            children: Vec::new(),
        }
    }

    /// `test "name" @tag {`, or a data-driven test's
    /// `test "name ${u.id}" @tag for u in <value> {`: its row's name is its
    /// parameter, and `for u in <value>` goes in its detail after its tags.
    fn test(&mut self, line: usize, start: usize, code: &str) -> Vec<Symbol> {
        let rest = &code[4..];
        let Some(open) = rest.find('"') else {
            return Vec::new();
        };
        let name_start = start + 4 + open + 1;
        let name_end = quoted_end(self.lines[line], name_start);
        let after = self.lines[line].get(name_end + 1..text::code_end(self.lines[line])).unwrap_or_default();
        let (tagged, rows) = match after.find(" for ").or_else(|| after.strip_prefix("for ").map(|_| 0)) {
            Some(at) => (&after[..at], Some(after[at..].trim().trim_end_matches('{').trim_end())),
            None => (after, None),
        };
        let mut detail: Vec<&str> = tagged.split_whitespace().filter(|word| word.starts_with('@')).collect();
        detail.extend(rows);
        let mut symbol = self.symbol(Kind::Test, line, (name_start, name_end), detail.join(" "));
        if let Some(var) = rows.and_then(|rows| rows.split_whitespace().nth(1)) {
            symbol.params.push(var.to_owned());
        }
        if code.ends_with('{') {
            symbol.end_line = self.close();
        }
        vec![symbol]
    }

    /// `fn name(param, param = default) {`.
    fn function(&mut self, line: usize, start: usize, code: &str) -> Vec<Symbol> {
        let after = &code[2..];
        let name_start = start + 2 + (after.len() - after.trim_start().len());
        let name_len = self.lines[line][name_start..].find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(0);
        if name_len == 0 {
            if code.ends_with('{') {
                self.close();
            }
            return Vec::new();
        }
        let header = &self.lines[line][name_start + name_len..text::code_end(self.lines[line])];
        let params_text = header.trim().trim_end_matches('{').trim();
        let inner = params_text.strip_prefix('(').and_then(|text| text.strip_suffix(')')).unwrap_or_default();
        let params = split_top(inner)
            .into_iter()
            .map(|param| param.split('=').next().unwrap_or_default().trim().to_owned())
            .filter(|param| !param.is_empty())
            .collect();
        let mut symbol = self.symbol(Kind::Function, line, (name_start, name_start + name_len), params_text.to_owned());
        symbol.params = params;
        if code.ends_with('{') {
            symbol.end_line = self.close();
        }
        vec![symbol]
    }

    /// `app name {`, its settings on the lines after.
    fn app(&mut self, line: usize, start: usize, code: &str) -> Vec<Symbol> {
        let name = code[3..].trim_end_matches('{').trim();
        let name_range = if name.is_empty() {
            (start, start + 3)
        } else {
            let at = start + 3 + code[3..].find(name).unwrap_or(0);
            (at, at + name.len())
        };
        let mut symbol = self.symbol(Kind::App, line, name_range, String::new());
        symbol.name = if name.is_empty() { "app".into() } else { format!("app {name}") };
        if code.ends_with('{') {
            symbol.end_line = self.close();
        }
        vec![symbol]
    }

    /// `alias name, other = selector`.
    fn alias(&mut self, line: usize, start: usize, code: &str) -> Vec<Symbol> {
        let mut symbols = self.named(Kind::Alias, line, start + 5, &code[5..], None);
        for symbol in &mut symbols {
            symbol.end_line = line;
        }
        symbols
    }

    /// `screen name = selector {`, its fields on the lines after.
    fn screen(&mut self, line: usize, start: usize, code: &str) -> Vec<Symbol> {
        let mut symbols = self.named(Kind::Screen, line, start + 6, &code[6..], None);
        if code.ends_with('{') {
            let (fields, end) = self.fields(symbols.first());
            for symbol in &mut symbols {
                symbol.end_line = end;
                symbol.children = fields
                    .iter()
                    .cloned()
                    .map(|mut field| {
                        let from = parent_path(&field);
                        rename(&mut field, &from, &symbol.path);
                        field
                    })
                    .collect();
            }
        }
        symbols
    }

    /// A block of fields inside `parent`, and its last line.
    fn fields(&mut self, parent: Option<&Symbol>) -> (Vec<Symbol>, usize) {
        let mut fields = Vec::new();
        while self.at < self.lines.len() {
            let line = self.at;
            self.at += 1;
            let (start, code) = text::code(self.lines[line]);
            if code.is_empty() {
                continue;
            }
            if code == "}" {
                return (fields, line);
            }
            let mut read = self.named(Kind::Field, line, start, code, parent);
            if code.ends_with('{') {
                let (inner, end) = self.fields(read.first());
                for field in &mut read {
                    field.end_line = end;
                    field.children = inner
                        .iter()
                        .cloned()
                        .map(|mut child| {
                            let from = parent_path(&child);
                            rename(&mut child, &from, &field.path);
                            child
                        })
                        .collect();
                }
            }
            fields.extend(read);
        }
        (fields, self.lines.len().saturating_sub(1))
    }

    /// `name, other = selector`, starting at byte `start` of `line`. A field's
    /// path and selector are its parent's and inside it.
    fn named(&mut self, kind: Kind, line: usize, start: usize, code: &str, parent: Option<&Symbol>) -> Vec<Symbol> {
        let Some(equals) = code.find('=') else {
            return Vec::new();
        };
        let written = code[equals + 1..].trim().trim_end_matches('{').trim().to_owned();
        let mut selector = Selector::parse(&expand(&written, &self.names)).ok();
        if let Some(parent) = parent {
            let inside = parent.selector.as_deref().and_then(|root| Selector::parse(root).ok());
            selector = match (selector, inside) {
                (Some(own), Some(root)) => own.inside(&root).ok(),
                _ => None,
            };
        }
        let source = self.lines[line];
        let mut symbols = Vec::new();
        let mut offset = start;
        for name in code[..equals].split(',') {
            let trimmed = name.trim();
            // Where in the line this name is, past any before it.
            let at = source[offset..].find(trimmed).map_or(offset, |found| offset + found);
            offset = at + trimmed.len() + 1;
            if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
                continue;
            }
            let mut symbol = self.symbol(kind, line, (at, at + trimmed.len()), written.clone());
            if let Some(parent) = parent {
                symbol.path = format!("{}.{}", parent.path, trimmed);
            }
            symbol.selector = selector.as_ref().map(|selector| selector.as_str().to_owned());
            if let Some(selector) = &symbol.selector {
                self.names.insert(symbol.path.clone(), selector.clone());
            }
            symbols.push(symbol);
        }
        symbols
    }
}

/// The path of what holds `field`: `inbox` for `inbox.compose`.
fn parent_path(field: &Symbol) -> String {
    field.path.rsplit_once('.').map_or_else(String::new, |(parent, _)| parent.to_owned())
}

/// Moves a field, and the fields inside it, from under `from` to under `to`:
/// a screen with two names has its fields under each.
fn rename(field: &mut Symbol, from: &str, to: &str) {
    if from == to || from.is_empty() {
        return;
    }
    if let Some(rest) = field.path.strip_prefix(from) {
        field.path = format!("{to}{rest}");
    }
    for child in &mut field.children {
        rename(child, from, to);
    }
}

/// The byte a quoted text that starts at `start` (past its quote) ends at.
fn quoted_end(line: &str, start: usize) -> usize {
    let mut escaped = false;
    for (at, c) in line[start..].char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return start + at,
            _ => {}
        }
    }
    line.len()
}

/// `text` split at its commas outside quotes, brackets and parentheses.
fn split_top(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut quoted, mut escaped, mut from) = (0i32, false, false, 0);
    for (at, c) in text.char_indices() {
        if quoted {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&text[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[from..]);
    parts
}

/// `text` with the names in it that `names` knows put in as `*:is(selector)`,
/// as the parser does, and for each of its bytes the byte of `text` it came
/// from (one more, for its end).
pub struct Expanded {
    pub text: String,
    pub from: Vec<usize>,
}

impl Expanded {
    /// The byte of the original text a byte of this one came from.
    pub fn original(&self, byte: usize) -> usize {
        self.from[byte.min(self.from.len() - 1)]
    }
}

/// Puts the names `names` knows into `text`. Words in quotes, ids (`#x`),
/// pseudo-classes (`:has`), properties (`[value`) and calls (`count(`) stay.
pub fn expand_mapped(text: &str, names: &BTreeMap<String, String>) -> Expanded {
    let mut out = String::new();
    let mut from = Vec::new();
    // Each byte of a piece copied as it was comes from the byte it was.
    let push = |out: &mut String, from: &mut Vec<usize>, piece: &str, at: usize| {
        from.extend((0..piece.len()).map(|index| at + index));
        out.push_str(piece);
    };
    let bytes = text.as_bytes();
    let mut at = 0;
    let mut quoted = false;
    while at < text.len() {
        let c = text[at..].chars().next().unwrap_or(' ');
        let len = c.len_utf8();
        if quoted {
            if c == '\\' {
                let next = text[at + 1..].chars().next().map_or(0, char::len_utf8);
                push(&mut out, &mut from, &text[at..at + 1 + next], at);
                at += 1 + next;
                continue;
            }
            if c == '"' {
                quoted = false;
            }
            push(&mut out, &mut from, &text[at..at + len], at);
            at += len;
            continue;
        }
        if c == '"' {
            quoted = true;
            push(&mut out, &mut from, "\"", at);
            at += 1;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let end = text[at..].char_indices().find(|(_, c)| !text::name_char(*c)).map_or(text.len(), |(i, _)| at + i);
            let word = text[at..end].trim_end_matches('.');
            let end = at + word.len();
            let before = text[..at].chars().next_back();
            let after = bytes.get(end).copied();
            let skip = matches!(before, Some('#' | ':' | '[' | '.' | '-')) || after == Some(b'(');
            match names.get(word) {
                Some(selector) if !skip => {
                    let piece = format!("*:is({selector})");
                    for _ in 0..piece.len() {
                        from.push(at);
                    }
                    out.push_str(&piece);
                    // The last byte of the name maps to its end.
                    if let Some(last) = from.last_mut() {
                        *last = end;
                    }
                }
                _ => push(&mut out, &mut from, word, at),
            }
            at = end;
            continue;
        }
        push(&mut out, &mut from, &text[at..at + len], at);
        at += len;
    }
    from.push(text.len());
    Expanded { text: out, from }
}

/// `text` with the names in it put in.
pub fn expand(text: &str, names: &BTreeMap<String, String>) -> String {
    expand_mapped(text, names).text
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"// Mail.
app mail {
  run "target/mail"
}

alias send, go = button "Send"

screen inbox = #inbox {
  compose = button "Compose"
  list = #mail-list {
    first_row = row first
  }
}

fn send_to(who, subject = "Hi") {
  type who into inbox.compose
  tap send
}

test "sends" @smoke @mail {
  send_to("ann")
}
"#;

    #[test]
    fn it_reads_every_definition() {
        let outline = Outline::read(FILE);
        let top: Vec<(Kind, &str, usize, usize)> = outline
            .symbols
            .iter()
            .map(|symbol| (symbol.kind, symbol.name.as_str(), symbol.line, symbol.end_line))
            .collect();
        assert_eq!(
            top,
            [
                (Kind::App, "app mail", 1, 3),
                (Kind::Alias, "send", 5, 5),
                (Kind::Alias, "go", 5, 5),
                (Kind::Screen, "inbox", 7, 12),
                (Kind::Function, "send_to", 14, 17),
                (Kind::Test, "sends", 19, 21),
            ]
        );
        let lines: Vec<&str> = FILE.lines().collect();
        let go = &outline.symbols[2];
        assert_eq!(&lines[go.line][go.name_range.0..go.name_range.1], "go");
        assert_eq!(outline.symbols[4].params, ["who", "subject"]);
        assert_eq!(outline.symbols[5].detail, "@smoke @mail");
        let test = &outline.symbols[5];
        assert_eq!(&lines[test.line][test.name_range.0..test.name_range.1], "sends");
    }

    #[test]
    fn a_data_driven_tests_row_is_its_parameter() {
        let outline = Outline::read(
            "test \"as ${u.name}\" @smoke for u in file json \"users.json\" {\n  type \"${u.name}\"\n}\ntest \"for all\" {\n}\n",
        );
        let (rows, plain) = (&outline.symbols[0], &outline.symbols[1]);
        assert_eq!((rows.kind, rows.name.as_str(), rows.end_line), (Kind::Test, "as ${u.name}", 2));
        assert_eq!(rows.detail, "@smoke for u in file json \"users.json\"");
        assert_eq!(rows.params, ["u"]);
        assert_eq!((plain.name.as_str(), plain.detail.as_str()), ("for all", ""));
        assert!(plain.params.is_empty());
    }

    #[test]
    fn fields_are_found_inside_their_screen() {
        let outline = Outline::read(FILE);
        let row = outline.named("inbox.list.first_row").unwrap();
        assert_eq!(row.line, 10);
        assert_eq!(row.selector.as_deref(), Some("row in #mail-list in #inbox first"));
        assert_eq!(outline.named("inbox.compose").unwrap().selector.as_deref(), Some(r#"button "Compose" in #inbox"#));
        assert_eq!(outline.named("go").unwrap().selector.as_deref(), Some(r#"button "Send""#));
        assert!(outline.named("sends").is_none(), "a test isn't called by name");
        assert_eq!(outline.block_at(16).unwrap().name, "send_to");
        assert_eq!(outline.block_at(9).unwrap().path, "inbox");
        assert_eq!(outline.block_at(4), None);
    }

    #[test]
    fn an_if_s_else_closes_one_branch_and_opens_the_next() {
        let outline =
            Outline::read("fn f() {\n  if #a {\n    tap #a\n  } else {\n    tap #b\n  }\n}\ntest \"t\" {\n}\n");
        let ends: Vec<(&str, usize, usize)> =
            outline.symbols.iter().map(|symbol| (symbol.name.as_str(), symbol.line, symbol.end_line)).collect();
        assert_eq!(ends, [("f", 0, 6), ("t", 7, 8)]);
    }

    #[test]
    fn a_screen_with_two_names_has_its_fields_under_each() {
        let outline = Outline::read("screen a, b = #x {\n  f = #y\n}\n");
        assert!(outline.named("a.f").is_some());
        assert_eq!(outline.named("b.f").unwrap().selector.as_deref(), Some("#y in #x"));
    }

    #[test]
    fn names_are_put_in_where_a_role_goes() {
        let names = BTreeMap::from([("inbox".to_owned(), "#inbox".to_owned()), ("send".into(), "#s".into())]);
        let expanded = expand_mapped(r#"button in inbox, send, #send, count(x), "send", :is(send)"#, &names);
        assert_eq!(expanded.text, r#"button in *:is(#inbox), *:is(#s), #send, count(x), "send", :is(*:is(#s))"#);
        let at = expanded.text.find("#send").unwrap();
        assert_eq!(expanded.original(at), r#"button in inbox, send, "#.len());
        assert_eq!(expanded.original(expanded.text.len()), expanded.from[expanded.from.len() - 1]);
    }
}
