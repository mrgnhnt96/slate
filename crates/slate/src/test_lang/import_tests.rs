//! `import "path"` and the global file.

use super::*;
use crate::steps::Step;
use crate::tree::Target;

/// Files by name, imported from any file by that name.
struct Files(Vec<(&'static str, &'static str)>);

impl Loader for Files {
    fn load(&mut self, _from: &str, path: &str) -> Result<Source, String> {
        let (name, text) = self.0.iter().find(|(name, _)| *name == path).ok_or(format!("no file {path}"))?;
        Ok(Source { name: (*name).to_owned(), text: (*text).to_owned() })
    }
}

fn read(text: &str, files: Vec<(&'static str, &'static str)>) -> Result<File, Vec<Error>> {
    parse_with("t.slate", text, None, &mut Files(files))
}

fn messages(errors: Vec<Error>) -> Vec<String> {
    errors.iter().map(ToString::to_string).collect()
}

const HELPERS: &str = "alias send = button \"Send\"\n\nscreen inbox = #inbox {\n  compose = button \"Compose\"\n}\n\nfn open(name) {\n  tap send\n  expect text(#title) == name\n}\n";

#[test]
fn an_import_gives_its_screens_aliases_and_functions() {
    let text = "import \"helpers.slate\"\n\ntest \"t\" {\n  tap inbox.compose\n  open(\"Inbox\")\n}\n";
    let file = read(text, vec![("helpers.slate", HELPERS)]).unwrap_or_else(|errors| panic!("{errors:?}"));
    let lines = &file.tests[0].lines;
    let Action::Step(Step::Press(Target::Select(selector))) = &lines[0].action else { panic!("{lines:?}") };
    assert_eq!(selector.as_str(), "button \"Compose\" in #inbox");
    assert!(matches!(&lines[1].action, Action::Call(call) if call.name == "open"));
    let used = &file.names[&4];
    assert_eq!(
        (used[0].name.as_str(), used[0].line, used[0].file.as_deref()),
        ("inbox.compose", 4, Some("helpers.slate"))
    );
    // The function keeps its own file's lines and names.
    let [open] = &file.functions[..] else { panic!("{:?}", file.functions) };
    let from = open.from.as_deref().unwrap();
    assert_eq!(from.file, "helpers.slate");
    assert_eq!(open.line, 7);
    assert_eq!(open.lines[0].line, 8);
    assert_eq!(from.names[&8][0].name, "send");
}

#[test]
fn imports_go_on_through_the_files_imported_each_read_once() {
    let text = "import \"a.slate\"\nimport \"b.slate\"\ntest \"t\" {\n  deep()\n  tap send\n}\n";
    let files = vec![
        ("a.slate", "import \"helpers.slate\"\n"),
        ("b.slate", "import \"helpers.slate\"\nfn deep() {\n  open(\"x\")\n}\n"),
        ("helpers.slate", HELPERS),
    ];
    let file = read(text, files).unwrap_or_else(|errors| panic!("{errors:?}"));
    let mut names: Vec<(&str, &str)> = file
        .functions
        .iter()
        .map(|function| (function.name.as_str(), function.from.as_deref().map_or("", |from| from.file.as_str())))
        .collect();
    names.sort_unstable();
    assert_eq!(names, [("deep", "b.slate"), ("open", "helpers.slate")]);
}

#[test]
fn a_problem_in_an_imported_file_is_told_where_it_is_imported() {
    let text = "test \"t\" {\n  tap #a\n}\nimport \"bad.slate\"\n";
    let files = vec![("bad.slate", "fn f() {\n  wiggle\n}\ntest \"x\" {\n}\n")];
    let said = messages(read(text, files).unwrap_err());
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].starts_with("4:8: bad.slate:2:3: `wiggle` isn't a step"), "{said:?}");
    assert!(said[1].starts_with("4:8: bad.slate:4:1: a test goes in a file that's run"), "{said:?}");

    // What it defines still counts: a call to it is no second problem.
    let files = vec![("bad.slate", "fn f() {\n  wiggle\n}\n")];
    let said = messages(read("import \"bad.slate\"\ntest \"t\" {\n  f()\n}\n", files).unwrap_err());
    assert_eq!(said.len(), 1, "{said:?}");
    let said = messages(read("import \"gone.slate\"\ntest \"t\" {\n}\n", vec![]).unwrap_err());
    assert_eq!(said, ["1:8: no file gone.slate"]);
    let said = messages(read("import helpers\ntest \"t\" {\n}\n", vec![]).unwrap_err());
    assert!(said[0].starts_with("1:8: expected the file's path in quotes"), "{said:?}");
    let said = messages(parse("import \"helpers.slate\"\ntest \"t\" {\n}\n").unwrap_err());
    assert!(said[0].contains("can't import another"), "{said:?}");
}

#[test]
fn files_can_t_import_in_a_circle() {
    let files = vec![("a.slate", "import \"b.slate\"\n"), ("b.slate", "import \"a.slate\"\n")];
    let said = messages(read("import \"a.slate\"\ntest \"t\" {\n}\n", files).unwrap_err());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("a.slate imports itself (a.slate → b.slate → a.slate)"), "{said:?}");
    let said = messages(read("import \"t.slate\"\ntest \"t\" {\n}\n", vec![("t.slate", "")]).unwrap_err());
    assert!(said[0].contains("t.slate imports itself (t.slate → t.slate)"), "{said:?}");
}

#[test]
fn a_name_two_files_define_is_a_problem() {
    let text = "import \"helpers.slate\"\nalias send = #send\ntest \"t\" {\n  let open = 1\n}\n";
    let said = messages(read(text, vec![("helpers.slate", HELPERS)]).unwrap_err());
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].starts_with("2:7: `send` is already an alias on line 1 of helpers.slate"), "{said:?}");
    assert!(said[1].contains("`open` is a function (line 7 of helpers.slate)"), "{said:?}");

    let files = vec![("helpers.slate", HELPERS), ("other.slate", "alias send = #send\n")];
    let said =
        messages(read("import \"helpers.slate\"\nimport \"other.slate\"\ntest \"t\" {\n}\n", files).unwrap_err());
    assert_eq!(
        said,
        [
            "2:8: `send` is an alias on line 1 of other.slate, and already an alias on line 1 of helpers.slate: a name means one thing"
        ]
    );
}

#[test]
fn the_global_file_is_imported_first() {
    let global = Source { name: "global.slate".into(), text: "import \"helpers.slate\"\nalias home = #home\n".into() };
    let mut files = Files(vec![("helpers.slate", HELPERS)]);
    let text = "test \"t\" {\n  tap home\n  open(\"x\")\n}\n";
    let file = parse_with("t.slate", text, Some(global.clone()), &mut files).unwrap();
    assert_eq!(file.names[&2][0].file.as_deref(), Some("global.slate"));
    assert_eq!(file.functions.len(), 1);
    // Importing what the global file does too is fine.
    let text = "import \"helpers.slate\"\ntest \"t\" {\n  tap send\n}\n";
    assert!(parse_with("t.slate", text, Some(global), &mut files).is_ok());

    let global = Source { name: "global.slate".into(), text: "alias home = #home\nwiggle\n".into() };
    let said = messages(parse_with("t.slate", "test \"t\" {\n}\n", Some(global), &mut files).unwrap_err());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("1:1: the global file global.slate: global.slate:2:1: expected a test"), "{said:?}");
}

/// Files by path, `${…}` in an import's path any run variable.
struct Unfilled(Vec<(&'static str, &'static str)>);

impl Loader for Unfilled {
    fn load(&mut self, from: &str, path: &str) -> Result<Source, String> {
        Files(self.0.clone()).load(from, path)
    }

    fn run_vars(&mut self, _: &str) -> RunVars {
        RunVars::Any
    }

    fn entries(&mut self, _: &str, folder: &str) -> Vec<String> {
        let inside = format!("{folder}/");
        self.0.iter().filter_map(|(name, _)| name.strip_prefix(&inside).map(str::to_owned)).collect()
    }
}

#[test]
fn a_run_variable_in_an_import_s_path_reads_the_file_with_each_file_that_fits() {
    let text = "import \"apps/${app}.slate\"\ntest \"t\" {\n  tap add\n  wiggle\n}\n";
    let apps = vec![("apps/hello.slate", "alias add = #clicker\n"), ("apps/flutter.slate", "alias add = #add\n")];
    let said = messages(parse_with("t.slate", text, None, &mut Unfilled(apps.clone())).unwrap_err());
    // A problem every read has is told once, as it is.
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("4:3: `wiggle` isn't a step"), "{said:?}");

    // One only some have says which.
    let mut apps = apps;
    apps[0].1 = "alias add\n";
    let text = "import \"apps/${app}.slate\"\ntest \"t\" {\n  tap add\n}\n";
    let said = messages(parse_with("t.slate", text, None, &mut Unfilled(apps.clone())).unwrap_err());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("1:8: with app=hello: apps/hello.slate:1:"), "{said:?}");

    // A second import with the variable takes the same value.
    let text = "import \"apps/${app}.slate\"\nimport \"more/${app}.slate\"\ntest \"t\" {\n  tap add\n}\n";
    let files = vec![
        ("apps/hello.slate", "alias add = #clicker\n"),
        ("apps/flutter.slate", "alias add = #add\n"),
        ("more/hello.slate", ""),
    ];
    let said = messages(parse_with("t.slate", text, None, &mut Unfilled(files)).unwrap_err());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("2:8: with app=flutter: no file more/flutter.slate"), "{said:?}");
    let said = messages(parse_with("t.slate", "import \"x/${app}.slate\"\n", None, &mut Unfilled(vec![])).unwrap_err());
    assert!(said[0].starts_with("1:8: no file fits x/${app}.slate"), "{said:?}");
}
