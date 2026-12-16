//! Problems in a file, as `slate check` finds them: the parser's, each
//! underlined from its column to the end of its line's code. A file it
//! imports is read from the folder it's in, and the project's global file
//! (`global.slate` beside the nearest slate.toml) with it. A `${…}` may
//! name the run variables of the slate.toml files above the file.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use lsp_types::{Diagnostic, DiagnosticSeverity, Position, Range};
use slate::test_lang::{Loader, RunVars, Source};

use crate::{text, vars};

/// The file beside a project's slate.toml that every test file imports.
pub const GLOBAL_FILE: &str = "global.slate";

/// The problems in `source`, the text of the file at `path` (None for one
/// that isn't saved anywhere, which can't import). `open` holds the text of
/// files the editor has open, which wins over what's on disk.
pub fn diagnose(source: &str, path: Option<&Path>, open: &HashMap<PathBuf, String>) -> Vec<Diagnostic> {
    let mut files = Files { open };
    let read = match path {
        Some(path) => {
            let path = clean(path);
            let global = global(&path).and_then(|global| files.read(&global).ok());
            slate::test_lang::parse_with(&path.display().to_string(), source, global, &mut files)
        }
        None => slate::test_lang::parse_with("", source, None, &mut Unsaved),
    };
    let Err(errors) = read else {
        return Vec::new();
    };
    let lines: Vec<&str> = source.lines().collect();
    errors
        .into_iter()
        .map(|error| {
            let line = error.line.saturating_sub(1);
            let text = lines.get(line).copied().unwrap_or_default();
            let start = text::char_column(text, error.column);
            let end = text::utf16(text, text[..text::code_end(text)].trim_end().len()).max(start + 1);
            Diagnostic {
                range: Range::new(Position::new(line as u32, start), Position::new(line as u32, end)),
                severity: Some(DiagnosticSeverity::ERROR),
                source: Some("slate".into()),
                message: error.message,
                ..Default::default()
            }
        })
        .collect()
}

/// Imported files, from the editor or the disk.
struct Files<'o> {
    open: &'o HashMap<PathBuf, String>,
}

impl Files<'_> {
    fn read(&self, path: &Path) -> Result<Source, String> {
        let text = match self.open.get(path) {
            Some(text) => text.clone(),
            None => std::fs::read_to_string(path).map_err(|error| format!("reading {}: {error}", path.display()))?,
        };
        Ok(Source { name: path.display().to_string(), text })
    }
}

impl Loader for Files<'_> {
    fn load(&mut self, from: &str, path: &str) -> Result<Source, String> {
        let folder = Path::new(from).parent().unwrap_or(Path::new(""));
        self.read(&clean(&folder.join(path)))
    }

    fn run_vars(&mut self, name: &str) -> RunVars {
        vars::names(Some(Path::new(name)))
    }

    fn entries(&mut self, from: &str, folder: &str) -> Vec<String> {
        let folder = Path::new(from).parent().unwrap_or(Path::new("")).join(folder);
        let Ok(entries) = std::fs::read_dir(clean(&folder)) else { return Vec::new() };
        entries.filter_map(|entry| Some(entry.ok()?.file_name().to_str()?.to_owned())).collect()
    }
}

/// A file that isn't saved anywhere: it can't import, and any `${name}`
/// may be a run variable of the project it'll go in.
struct Unsaved;

impl Loader for Unsaved {
    fn load(&mut self, _: &str, _: &str) -> Result<Source, String> {
        Err("this file isn't saved, so it can't import another".into())
    }

    fn run_vars(&mut self, _: &str) -> RunVars {
        vars::names(None)
    }
}

/// The global file of the project the file at `path` is in, when there is
/// one and it isn't `path`.
pub fn global(path: &Path) -> Option<PathBuf> {
    let project = path.parent()?.ancestors().find(|dir| dir.join("slate.toml").is_file())?;
    let global = project.join(GLOBAL_FILE);
    (global.is_file() && global != path).then_some(global)
}

/// `path` with `.` and `..` worked out: one file, one name.
pub fn clean(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part),
        }
    }
    clean
}

/// The path of a `file://` URI.
pub fn uri_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |byte: u8| (byte as char).to_digit(16);
        match (bytes[at], bytes.get(at + 1).copied().and_then(hex), bytes.get(at + 2).copied().and_then(hex)) {
            (b'%', Some(high), Some(low)) => {
                decoded.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                decoded.push(byte);
                at += 1;
            }
        }
    }
    Some(PathBuf::from(String::from_utf8(decoded).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagnose(source: &str) -> Vec<Diagnostic> {
        super::diagnose(source, None, &HashMap::new())
    }

    #[test]
    fn a_file_that_reads_has_no_problems() {
        assert!(diagnose("test \"t\" {\n  tap #send\n}\n").is_empty());
    }

    #[test]
    fn a_data_driven_test_reads_and_rows_from_the_tree_are_pointed_at() {
        let ok =
            "test \"as ${u.name}\" @smoke for u in file json \"users.json\" {\n  type \"${u.name}\" into #email\n}\n";
        assert!(diagnose(ok).is_empty(), "{:?}", diagnose(ok));
        let found = diagnose("test \"t\" for row in #rows {\n  wait 1s\n}\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("before the app starts"), "{found:?}");
        assert_eq!(found[0].range.start.line, 0);
    }

    #[test]
    fn indexes_and_ranges_read_and_a_broken_one_is_pointed_at() {
        let ok = "test \"t\" {\n  let xs = [[1, 2], [3]]\n  let a = xs[-1][0]\n  let b = xs[0][0..1]\n}\n";
        assert!(diagnose(ok).is_empty());
        assert_eq!(diagnose("test \"t\" {\n  let xs = [1]\n  let a = xs[0\n}\n").len(), 1);
    }

    #[test]
    fn data_stages_null_and_coalesce_read_and_a_wrong_stage_is_pointed_at() {
        let ok = "test \"t\" {\n  let u = {a: null, b: [1, 2]}\n  let k = u | keys | join \", \"\n  let n = u.a ?? null\n  \
                  let r = u.b | sum | round 2\n  assume u | has \"a\"\n}\n";
        assert!(diagnose(ok).is_empty(), "{:?}", diagnose(ok));
        let found = diagnose("test \"t\" {\n  let k = [1] | wiggle\n}\n");
        assert_eq!(found.len(), 1);
        assert!(found[0].message.contains("flatten"), "{found:?}");
    }

    #[test]
    fn a_check_of_a_script_value_is_pointed_at_with_its_fix() {
        let found = diagnose("test \"t\" {\n  let n = 1\n  expect n == 1\n}\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.ends_with("check it with assume n == 1"), "{found:?}");
        assert_eq!((found[0].range.start.line, found[0].range.start.character), (2, 2));
    }

    #[test]
    fn dates_ids_and_made_up_values_read_and_a_broken_one_is_pointed_at() {
        let ok = "test \"t\" {\n  let due = now + 3d | format \"yyyy-MM-dd\"\n  let id = uuid\n  let at = date \"2026-01-05\"\n  \
                  let who = random email\n  let pin = random digits 6\n  let note = random text 12\n}\n";
        assert!(diagnose(ok).is_empty());
        let found = diagnose("test \"t\" {\n  let x = random digits\n  let now = 1\n}\n");
        assert_eq!(found.len(), 2, "{found:?}");
    }

    #[test]
    fn files_env_log_and_save_read_and_a_wrong_one_is_pointed_at() {
        let ok = "test \"t\" {\n  let u = file json \"u.json\"\n  let h = env(\"HOME\", \"x\")\n  log u\n  \
                  save u to \"out ${h}.json\"\n}\n";
        assert!(diagnose(ok).is_empty(), "{:?}", diagnose(ok));
        let found = diagnose("test \"t\" {\n  let u = file xml \"u.xml\"\n  save u to \"u.png\"\n  log nope\n}\n");
        assert_eq!(found.len(), 3, "{found:?}");
    }

    #[test]
    fn shell_options_read_and_a_wrong_one_is_pointed_at() {
        let ok = "test \"t\" {\n  let u = {a: 1}\n  let r = shell result \"cat\" env { A: u.a } input u timeout 2m\n  \
                  let c = r.code\n}\n";
        assert!(diagnose(ok).is_empty(), "{:?}", diagnose(ok));
        let found = diagnose("test \"t\" {\n  let r = shell text \"x\" timeout 11m\n}\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("10m"), "{found:?}");
        let twice = diagnose("test \"t\" {\n  let r = shell text \"x\" input 1 input 2\n}\n");
        assert!(twice[0].message.contains("once"), "{twice:?}");
    }

    #[test]
    fn http_requests_read_and_a_wrong_one_is_pointed_at() {
        let ok = "test \"t\" {\n  let u = {a: 1}\n  let r = http post \"https://api.test/u/${u.a}\" headers { \"X-Key\": u.a } \
                  body u timeout 5s\n  let s = r.status\n  let d = http delete \"http://localhost:8080\"\n}\n";
        assert!(diagnose(ok).is_empty(), "{:?}", diagnose(ok));
        let found = diagnose("test \"t\" {\n  let r = http fetch \"https://api.test\"\n}\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("get, post, put, patch or delete"), "{found:?}");
        let bare = diagnose("test \"t\" {\n  let r = http get \"api.test\"\n}\n");
        assert!(bare[0].message.contains("https://"), "{bare:?}");
        let twice = diagnose("test \"t\" {\n  let r = http get \"http://x\" timeout 1s timeout 2s\n}\n");
        assert!(twice[0].message.contains("once"), "{twice:?}");
    }

    #[test]
    fn imports_are_read_from_the_file_s_folder_the_editor_s_text_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("slate.toml"), "").unwrap();
        std::fs::write(dir.path().join("global.slate"), "alias done = #done\n").unwrap();
        std::fs::create_dir(dir.path().join("lib")).unwrap();
        let helpers = dir.path().join("lib/helpers.slate");
        std::fs::write(&helpers, "fn greet() {\n  tap #hi\n}\n").unwrap();
        let path = dir.path().join("tests/t.slate");
        let source = "import \"../lib/helpers.slate\"\ntest \"t\" {\n  greet()\n  tap done\n}\n";
        let none = HashMap::new();
        assert!(super::diagnose(source, Some(&path), &none).is_empty());
        // What's open in the editor wins over the disk.
        let open = HashMap::from([(helpers.clone(), "fn greet() {\n  wiggle\n}\n".to_owned())]);
        let found = super::diagnose(source, Some(&path), &open);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].range.start, Position::new(0, 7));
        assert!(found[0].message.contains("helpers.slate:2:3: `wiggle` isn't a step"), "{found:?}");
        let found = super::diagnose("import \"gone.slate\"\n", Some(&path), &none);
        assert!(found[0].message.starts_with("reading "), "{found:?}");
    }

    #[test]
    fn an_import_naming_a_run_variable_reads_each_file_that_fits() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("slate.toml"), "[vars.app]\n").unwrap();
        std::fs::create_dir(dir.path().join("apps")).unwrap();
        std::fs::write(dir.path().join("apps/hello.slate"), "alias add = #clicker\n").unwrap();
        std::fs::write(dir.path().join("apps/flutter.slate"), "alias add\n").unwrap();
        let path = dir.path().join("counter.slate");
        let source = "import \"apps/${app}.slate\"\ntest \"t\" {\n  tap add\n}\n";
        let found = super::diagnose(source, Some(&path), &HashMap::new());
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.starts_with("with app=flutter: "), "{found:?}");
    }

    #[test]
    fn a_value_in_text_is_checked_against_the_file_s_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("slate.toml"), "[vars.user]\ndescription = \"Who\"\n").unwrap();
        let path = dir.path().join("t.slate");
        let source =
            "test \"t\" {\n  let n = 2\n  type \"${user} ${port} ${n}\"\n  tap #row-${n}\n  type \"${who}\"\n}\n";
        let found = super::diagnose(source, Some(&path), &HashMap::new());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].range.start, Position::new(4, 8), "the $ of ${{who}}");
        assert!(found[0].message.contains("`who` isn't known here"), "{found:?}");
        let found = super::diagnose("test \"t\" {\n  let user = 1\n}\n", Some(&path), &HashMap::new());
        assert!(found[0].message.contains("a run variable"), "{found:?}");
        // Unsaved, its slate.toml is anyone's guess.
        assert!(diagnose("test \"t\" {\n  type \"${user}\"\n}\n").is_empty());
    }

    #[test]
    fn the_global_file_s_before_all_values_are_known_and_set_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("slate.toml"), "").unwrap();
        std::fs::write(dir.path().join("global.slate"), "before all {\n  let token = \"t\"\n}\n").unwrap();
        let path = dir.path().join("t.slate");
        let source = "test \"t\" {\n  type \"${token}\" into #row-${token}\n}\n";
        assert!(super::diagnose(source, Some(&path), &HashMap::new()).is_empty());
        let found = super::diagnose("test \"t\" {\n  let token = 1\n}\n", Some(&path), &HashMap::new());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].range.start, Position::new(1, 6));
        assert!(
            found[0].message.starts_with("`token` is set in global.slate's before all block (line 1)"),
            "{found:?}"
        );
    }

    #[test]
    fn a_file_uri_is_a_path() {
        assert_eq!(uri_path("file:///a/my%20tests/t.slate"), Some(PathBuf::from("/a/my tests/t.slate")));
        assert_eq!(uri_path("untitled:Untitled-1"), None);
    }

    #[test]
    fn every_problem_is_underlined_where_it_is() {
        let found = diagnose("test \"t\" {\n  tap #send\n  flap #send // a comment\n  wait 3\n}\n");
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].range, Range::new(Position::new(2, 2), Position::new(2, 12)), "{found:?}");
        assert_eq!(found[1].range.start.line, 3);
        assert!(found.iter().all(|found| !found.message.is_empty()));
    }
}
