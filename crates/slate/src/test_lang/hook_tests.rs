//! `before all`, `before each`, `after each` and `after all` blocks.

use super::*;
use crate::steps::Step;

/// Files by name, imported from any file by that name.
struct Files(Vec<(&'static str, &'static str)>);

impl Loader for Files {
    fn load(&mut self, _from: &str, path: &str) -> Result<Source, String> {
        let (name, text) = self.0.iter().find(|(name, _)| *name == path).ok_or(format!("no file {path}"))?;
        Ok(Source { name: (*name).to_owned(), text: (*text).to_owned() })
    }
}

fn read(text: &str, global: Option<&str>, files: Vec<(&'static str, &'static str)>) -> Result<File, Vec<Error>> {
    let global = global.map(|text| Source { name: "global.slate".into(), text: text.into() });
    parse_with("t.slate", text, global, &mut Files(files))
}

fn messages(errors: Vec<Error>) -> Vec<String> {
    errors.iter().map(ToString::to_string).collect()
}

/// Each hook: when, its file ("" for the file's own), its line, and whether
/// it's the global file's.
fn hooks(file: &File) -> Vec<(When, &str, usize, bool)> {
    file.hooks
        .iter()
        .map(|hook| {
            let from = hook.from.as_deref().map_or("", |from| from.file.as_str());
            (hook.when, from, hook.line, hook.global)
        })
        .collect()
}

#[test]
fn a_file_has_a_block_of_each_kind_with_its_lines() {
    let text = "before all {\n  tap #login\n}\nbefore each {\n  tap #home\n}\n\ntest \"t\" {\n  tap #a\n}\n\nafter each {\n  shot \"end\"\n}\nafter all {\n  tap #logout\n}\n";
    let file = read(text, None, vec![]).unwrap_or_else(|errors| panic!("{errors:?}"));
    assert_eq!(
        hooks(&file),
        [
            (When::BeforeAll, "", 1, false),
            (When::BeforeEach, "", 4, false),
            (When::AfterEach, "", 12, false),
            (When::AfterAll, "", 15, false),
        ]
    );
    assert_eq!(file.hooks[0].lines[0].line, 2);
    assert!(matches!(file.hooks[2].lines[0].action, Action::Step(Step::Shot(ref name)) if name == "end"));
    assert_eq!(file.tests.len(), 1);
}

#[test]
fn the_global_file_s_and_imported_files_hooks_go_outside_the_file_s_own() {
    let text = "import \"a.slate\"\nimport \"b.slate\"\nbefore each {\n  tap #mine\n}\ntest \"t\" {\n}\n";
    let files = vec![
        ("a.slate", "import \"helpers.slate\"\nbefore each {\n  tap #a\n}\n"),
        ("b.slate", "import \"helpers.slate\"\nafter all {\n  tap #b\n}\n"),
        ("helpers.slate", "before each {\n  tap #helpers\n}\n"),
    ];
    let global = "before all {\n  tap #global\n}\n";
    let file = read(text, Some(global), files).unwrap_or_else(|errors| panic!("{errors:?}"));
    // helpers.slate, imported twice, plays once, ahead of the file that
    // imports it.
    assert_eq!(
        hooks(&file),
        [
            (When::BeforeAll, "global.slate", 1, true),
            (When::BeforeEach, "helpers.slate", 1, false),
            (When::BeforeEach, "a.slate", 2, false),
            (When::AfterAll, "b.slate", 2, false),
            (When::BeforeEach, "", 3, false),
        ]
    );
}

#[test]
fn a_file_the_global_file_imports_has_global_hooks_played_once() {
    let text = "import \"helpers.slate\"\ntest \"t\" {\n}\n";
    let files = vec![("helpers.slate", "after all {\n  tap #x\n}\n")];
    let global = "import \"helpers.slate\"\n";
    let file = read(text, Some(global), files).unwrap_or_else(|errors| panic!("{errors:?}"));
    assert_eq!(hooks(&file), [(When::AfterAll, "helpers.slate", 1, true)]);
}

#[test]
fn each_hooks_know_the_test_as_test_and_all_hooks_do_not() {
    let text = "after each {\n  expect test.status == \"passed\"\n}\ntest \"t\" {\n}\n";
    read(text, None, vec![]).unwrap_or_else(|errors| panic!("{errors:?}"));

    let said = messages(read("after all {\n  expect test.status == \"passed\"\n}\n", None, vec![]).unwrap_err());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("2:"), "{said:?}");
}

#[test]
fn a_hook_says_what_is_wrong_with_it() {
    let said = messages(read("before {\n  tap #a\n}\ntest \"t\" {\n}\n", None, vec![]).unwrap_err());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("1:8: expected all or each after before, like before each {"), "{said:?}");

    let said = messages(read("after each {\n  tap #a\n}\nafter each {\n}\n", None, vec![]).unwrap_err());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("4:1: a file has one after each block, and it's on line 1"), "{said:?}");

    // One left open stops at the block after it.
    let said = messages(read("before each {\n  tap #a\ntest \"t\" {\n  tap #b\n}\n", None, vec![]).unwrap_err());
    assert!(said[0].starts_with("3:1: this before each block (line 1) has no closing } before this"), "{said:?}");

    let said = messages(read("test \"t\" {\n  before each {\n  }\n}\n", None, vec![]).unwrap_err());
    assert!(said[0].contains("this test (line 1) has no closing }"), "{said:?}");
}
