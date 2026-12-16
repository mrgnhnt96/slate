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
    let text = "after each {\n  assume test.status == \"passed\"\n}\ntest \"t\" {\n}\n";
    read(text, None, vec![]).unwrap_or_else(|errors| panic!("{errors:?}"));

    let said = messages(read("after all {\n  assume test.status == \"passed\"\n}\n", None, vec![]).unwrap_err());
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

#[test]
fn a_before_all_block_s_variables_are_the_file_s_tests_and_hooks() {
    // Its block comes after the tests that read it: it's read first.
    let text = "test \"t\" {\n  type \"${token}\" into [id=\"${user.id}\"]\n  let out = shell text \"echo ${token}\"\n  assume user.id == 3\n}\nbefore each {\n  tap #row-${user.id}\n}\nafter all {\n  type token into #search\n}\nbefore all {\n  let token = \"abc\"\n  let user = { id: 3 }\n  if #banner is visible {\n    let hidden = 1\n  }\n}\n";
    let file = read(text, None, vec![]).unwrap_or_else(|errors| panic!("{errors:?}"));
    let before = file.hooks.iter().find(|hook| hook.when == When::BeforeAll).unwrap();
    assert_eq!(before.lets, ["token", "user"], "an if's let is only its branch's");
    assert!(file.hooks.iter().filter(|hook| hook.when != When::BeforeAll).all(|hook| hook.lets.is_empty()));

    let said = messages(read(&text.replace("echo ${token}", "echo ${hidden}"), None, vec![]).unwrap_err());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("3:"), "{said:?}");
}

#[test]
fn the_global_file_s_before_all_variables_are_every_file_s() {
    let global = "before all {\n  let token = \"abc\"\n}\n";
    let files = vec![("lib.slate", "before all {\n  let seeded = [1, 2]\n}\n")];
    let text = "import \"lib.slate\"\nbefore all {\n  let mine = \"${token}-${seeded[0]}\"\n}\ntest \"t\" {\n  tap text \"${token} ${mine} ${seeded[1]}\"\n}\n";
    let file = read(text, Some(global), files).unwrap_or_else(|errors| panic!("{errors:?}"));
    let lets: Vec<(&str, &[String])> = file
        .hooks
        .iter()
        .map(|hook| (hook.from.as_deref().map_or("", |from| from.file.as_str()), hook.lets.as_slice()))
        .collect();
    let (token, seeded, mine) = (["token".to_owned()], ["seeded".to_owned()], ["mine".to_owned()]);
    assert_eq!(lets, [("global.slate", &token[..]), ("lib.slate", &seeded[..]), ("", &mine[..])]);
}

#[test]
fn a_test_or_hook_can_t_set_a_before_all_variable_again_but_a_function_can() {
    let global = "before all {\n  let token = \"abc\"\n}\n";
    let said = |text: &str| messages(read(text, Some(global), vec![]).unwrap_err());

    let found = said("before all {\n  let user = 1\n}\ntest \"t\" {\n  let user = 2\n}\n");
    assert_eq!(
        found,
        [
            "5:7: `user` is set in the before all block (line 1), and the tests only read it; call the variable something else"
        ]
    );
    let found = said("test \"t\" {\n  for token in [1] {\n  }\n}\n");
    assert!(
        found[0]
            .starts_with("2:7: `token` is set in global.slate's before all block (line 1), and the tests only read it"),
        "{found:?}"
    );
    let found = said("before all {\n  let token = 2\n}\n");
    assert!(found[0].starts_with("2:7: `token` is set in global.slate's"), "{found:?}");
    let found =
        said("fn f() {\n  return 1\n}\nafter each {\n  if test.status == \"failed\" {\n    let token = f()\n  }\n}\n");
    assert!(found[0].starts_with("6:9: `token` is set in global.slate's"), "{found:?}");

    // A function plays with its own variables.
    let text = "fn f(token) {\n  let user = token\n  type user into #a\n}\nbefore all {\n  let user = 1\n}\ntest \"t\" {\n  f(token)\n}\n";
    read(text, Some(global), vec![]).unwrap_or_else(|errors| panic!("{errors:?}"));
    // And can't see the before all's.
    let found = said("fn f() {\n  type token into #a\n}\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("2:"), "{found:?}");
}

#[test]
fn a_file_has_one_before_all_block_wherever_they_are() {
    let said = messages(
        read("test \"t\" {\n}\nbefore all {\n  let a = 1\n}\nbefore all {\n  tap #b\n}\n", None, vec![]).unwrap_err(),
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("6:1: a file has one before all block, and it's on line 3"), "{said:?}");

    // A problem in one is told once.
    let said = messages(read("before all {\n  tap\n}\ntest \"t\" {\n}\n", None, vec![]).unwrap_err());
    assert_eq!(said.len(), 1, "{said:?}");
}
