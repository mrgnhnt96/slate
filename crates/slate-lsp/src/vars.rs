//! The run variables a file may name in `${…}`: those declared in the
//! slate.toml files above it, and slate's own. A run variable is filled in
//! before the file is read; any other `${…}` is a test's value, filled as
//! its line plays.

use std::path::{Path, PathBuf};

use slate::test_lang::RunVars;

use crate::text;

/// The file that declares run variables.
const FILE_NAME: &str = "slate.toml";

/// Slate's own, filled in for each app instance.
const BUILT_INS: [(&str, &str); 3] = [
    ("data", "the app instance's own data folder"),
    ("port", "the port the app instance serves on"),
    ("slot", "the app instance's number"),
];

/// A run variable and what it's for.
#[derive(Clone, Debug, PartialEq)]
pub struct RunVar {
    pub name: String,
    /// Its `description`, or what slate fills it with.
    pub about: String,
}

/// The run variables of the file at `path`, or slate's own alone for a
/// file that isn't saved anywhere.
pub fn of(path: Option<&Path>) -> Vec<RunVar> {
    let mut vars: Vec<RunVar> = BUILT_INS
        .iter()
        .map(|(name, about)| RunVar { name: (*name).into(), about: format!("slate's own: {about}") })
        .collect();
    for file in path.map(files).unwrap_or_default() {
        if let Ok(text) = std::fs::read_to_string(&file) {
            declared(&text, &mut vars);
        }
    }
    vars
}

/// What the parser checks `${…}` against: the names when the file is
/// saved, any name when it isn't, since its slate.toml is unknown.
pub fn names(path: Option<&Path>) -> RunVars {
    match path {
        Some(_) => RunVars::Known(of(path).into_iter().map(|var| var.name).collect()),
        None => RunVars::Any,
    }
}

/// A `${…}` on a line.
#[derive(Clone, Debug, PartialEq)]
pub struct Hole<'a> {
    /// The byte of its `$`.
    pub start: usize,
    /// The byte past its `}`, or the end of the line's code without one.
    pub end: usize,
    /// What's inside: `u.name` in `${u.name}`.
    pub code: &'a str,
}

impl Hole<'_> {
    /// The byte its code starts at.
    pub fn inner(&self) -> usize {
        self.start + 2
    }

    /// The name its value comes from: `u` in `${u.name}`.
    pub fn root(&self) -> &str {
        self.code.split(['.', '[']).next().unwrap_or_default().trim()
    }
}

/// The `${…}` that `byte` of `line` is in, or is just past the end of;
/// `$$` is a `$`.
pub fn hole_at(line: &str, byte: usize) -> Option<Hole<'_>> {
    let code_end = text::code_end(line);
    let bytes = line.as_bytes();
    let mut at = 0;
    while at < code_end {
        match (bytes[at], bytes.get(at + 1)) {
            (b'$', Some(b'$')) => at += 2,
            (b'$', Some(b'{')) => {
                let close = line[at + 2..code_end].find('}').map(|close| at + 2 + close);
                let end = close.map_or(code_end, |close| close + 1);
                let hole = Hole { start: at, end, code: &line[at + 2..close.unwrap_or(code_end)] };
                if (hole.start..=hole.end).contains(&byte) {
                    return Some(hole);
                }
                at = end;
            }
            _ => at += 1,
        }
    }
    None
}

/// The files that may declare the variables of the file at `path`: each
/// slate.toml from its folder up, outermost first. The run reads the one
/// above where it starts and the one beside the file, which an editor
/// can't know, so it takes them all.
fn files(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> =
        dir.ancestors().map(|dir| dir.join(FILE_NAME)).filter(|file| file.is_file()).collect();
    found.reverse();
    found
}

/// The variables a slate.toml declares: each `[vars.name]` table, or each
/// key of a `[vars]` table, with its `description`.
fn declared(text: &str, vars: &mut Vec<RunVar>) {
    let mut table: Option<String> = None;
    let mut in_vars = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(header) =
            line.strip_prefix('[').and_then(|rest| rest.split_once(']')).map(|(header, _)| header.trim())
        {
            in_vars = header == "vars";
            table = header.strip_prefix("vars.").map(|name| unquote(name.trim()));
            if let Some(name) = &table {
                add(vars, name, None);
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = unquote(key.trim());
        match &table {
            Some(name) if key == "description" => add(vars, name, Some(text_of(value))),
            Some(_) => {}
            None if in_vars => {
                let about =
                    value.split_once("description").map(|(_, rest)| text_of(rest.trim_start_matches([' ', '='])));
                add(vars, &key, about);
            }
            None => {}
        }
    }
}

fn add(vars: &mut Vec<RunVar>, name: &str, about: Option<String>) {
    let about = about.unwrap_or_else(|| format!("from {FILE_NAME}"));
    match vars.iter_mut().find(|var| var.name == name) {
        Some(var) => var.about = about,
        None => vars.push(RunVar { name: name.to_owned(), about }),
    }
}

/// A TOML string's text, from its opening quote.
fn text_of(value: &str) -> String {
    let value = value.trim();
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''));
    match quote {
        Some(quote) => value[1..].split(quote).next().unwrap_or_default().to_owned(),
        None => value.to_owned(),
    }
}

fn unquote(name: &str) -> String {
    name.trim_matches(['"', '\'']).to_owned()
}

/// A variable a `before all` block sets: the file's tests and hooks read
/// it, and every file's for the global file's.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    pub name: String,
    /// `the before all block (line 2)`, `global.slate's before all block (line 2)`.
    pub by: String,
}

/// The before all blocks' variables the file at `path` reads: its global
/// file's, then its own.
pub fn kept_of(path: Option<&Path>, source: &str) -> Vec<Kept> {
    let global = path.and_then(crate::diagnose::global).and_then(|global| std::fs::read_to_string(global).ok());
    kept(source, global.as_deref())
}

/// The variables the before all blocks of the global file's `global` and
/// of `source` set.
pub fn kept(source: &str, global: Option<&str>) -> Vec<Kept> {
    let mut kept = Vec::new();
    if let Some(global) = global {
        set_in(global, &format!("{}'s ", crate::diagnose::GLOBAL_FILE), &mut kept);
    }
    set_in(source, "the ", &mut kept);
    kept
}

/// The `let`s at the top of `source`'s before all block: those in an
/// `if` or a loop are only theirs.
fn set_in(source: &str, whose: &str, kept: &mut Vec<Kept>) {
    let (mut depth, mut block) = (0usize, None);
    for (at, line) in source.lines().enumerate() {
        let (_, code) = text::code(line);
        let mut words = code.split_whitespace();
        match (words.next(), words.next()) {
            (Some("before"), Some(all)) if depth == 0 && all.starts_with("all") && code.ends_with('{') => {
                block = Some(at + 1);
            }
            (Some("let"), Some(name)) if depth == 1 => {
                let name = name.trim_end_matches('=');
                if let Some(line) = block.filter(|_| !kept.iter().any(|kept| kept.name == name)) {
                    kept.push(Kept { name: name.to_owned(), by: format!("{whose}before all block (line {line})") });
                }
            }
            _ => {}
        }
        for c in code.chars() {
            match c {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        if depth == 0 {
            block = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn before_all_variables_are_the_global_file_s_then_the_file_s_own() {
        let global = "before all {\n  let token = \"t\"\n}\n";
        let file = "test \"t\" {\n  let mine = 1\n}\n// before all {\nbefore all {\n  let id = 2\n  if #a is visible {\n    let hidden = 3\n  }\n  let row = \"${id}\"\n}\nafter all {\n  let after = 4\n}\n";
        let said: Vec<String> =
            kept(file, Some(global)).into_iter().map(|kept| format!("{}: {}", kept.name, kept.by)).collect();
        assert_eq!(
            said,
            [
                "token: global.slate's before all block (line 1)",
                "id: the before all block (line 5)",
                "row: the before all block (line 5)",
            ]
        );
    }

    #[test]
    fn a_hole_is_found_around_a_place() {
        let line = r#"  type "$${x} ${u.name} and ${users[0]" // ${c}"#;
        let at = |part: &str| line.find(part).unwrap();
        let hole = hole_at(line, at("name")).unwrap();
        assert_eq!((&line[hole.start..hole.end], hole.code, hole.root()), ("${u.name}", "u.name", "u"));
        assert_eq!(hole_at(line, at("x")), None, "$$ is a $");
        let open = hole_at(line, at("users") + 2).unwrap();
        assert_eq!((open.code, open.root()), ("users[0]\" ", "users"), "an unclosed one runs to the code's end");
        assert_eq!(hole_at(line, at("c}")), None, "a comment holds none");
        assert_eq!(hole_at(line, at(" and")), Some(hole.clone()), "just past its }}");
        assert_eq!(hole_at(line, at("and")), None);
    }

    #[test]
    fn a_project_s_variables_are_read_from_its_slate_toml() {
        let dir = tempfile::tempdir().unwrap();
        let project =
            "app = \"x\"\n\n[vars.user]\ndescription = \"Who signs in\"\n\n[vars.\"password\"]\nsecret = true\n";
        std::fs::write(dir.path().join("slate.toml"), project).unwrap();
        std::fs::create_dir(dir.path().join("tests")).unwrap();
        std::fs::write(dir.path().join("tests/slate.toml"), "[vars]\nteam = { description = \"The team\" }\n").unwrap();
        let found = of(Some(&dir.path().join("tests/t.slate")));
        let said: Vec<String> = found.iter().map(|var| format!("{}: {}", var.name, var.about)).collect();
        assert_eq!(
            said,
            [
                "data: slate's own: the app instance's own data folder",
                "port: slate's own: the port the app instance serves on",
                "slot: slate's own: the app instance's number",
                "user: Who signs in",
                "password: from slate.toml",
                "team: The team",
            ]
        );
        assert_eq!(names(None), RunVars::Any);
        assert!(names(Some(&dir.path().join("t.slate"))).has("user"));
        assert!(!names(Some(&dir.path().join("t.slate"))).has("team"), "the folder's own file is only its tests'");
    }
}
