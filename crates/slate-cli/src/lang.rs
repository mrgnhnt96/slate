//! `.slate` test files (`slate::test_lang`) read into the run's tests: each
//! `test` block a test, and the `app` block a settings layer above
//! slate.toml.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use slate::test_lang::{self, Action, Video};

use crate::config::{AppFile, File, Layer};
use crate::record::Encoding;
use crate::run::{Function, Item, Line, Test};

/// The extension of a test file.
pub const EXTENSION: &str = "slate";

/// Whether `path` is a `.slate` test file.
pub fn is_test_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == EXTENSION)
}

/// Reads a `.slate` file's text (its `${…}` filled in) as tests. A problem
/// names the file, line and column, and shows the line: every problem in
/// the file at once.
pub fn tests(path: &Path, text: &str) -> Result<Vec<Test>, String> {
    let file = path.display().to_string();
    let parsed = test_lang::parse(text).map_err(|errors| {
        errors.iter().map(|error| format!("{file}:{}", error.pointed())).collect::<Vec<_>>().join("\n")
    })?;
    if parsed.tests.is_empty() {
        return Err(format!("{file}: no tests in it; a test reads test \"name\" {{ with its steps on the lines after"));
    }
    let functions: Arc<BTreeMap<String, Function>> = Arc::new(
        parsed
            .functions
            .into_iter()
            .map(|function| {
                let held = Function { params: function.params, line: function.line, lines: lines(function.lines) };
                (function.name, held)
            })
            .collect(),
    );
    let names = Arc::new(parsed.names);
    parsed
        .tests
        .into_iter()
        .map(|test| {
            let mut test = Test {
                name: test.name,
                tags: test.tags,
                file: file.clone(),
                path: path.to_owned(),
                lines: lines(test.lines),
                expanded: None,
                functions: functions.clone(),
                names: names.clone(),
            };
            // An app slate launches reads its steps as JSON.
            let steps = serde_json::to_string_pretty(&test.steps()).map_err(|error| format!("{file}: {error}"))?;
            test.expanded = Some(steps);
            Ok(test)
        })
        .collect()
}

fn lines(lines: Vec<test_lang::Line>) -> Vec<Line> {
    lines.into_iter().map(|line| Line { item: item(line.action), line: line.line }).collect()
}

fn item(action: Action) -> Item {
    match action {
        Action::Step(step) => Item::Step(step),
        Action::Record { name, format } => Item::Record {
            name,
            encoding: format.map(|format| match format {
                Video::Gif => Encoding::Gif,
                Video::Mp4 => Encoding::Mp4,
            }),
        },
        Action::StopRecord(name) => Item::StopRecord(name),
        Action::Value(eval) => Item::Value(eval),
        Action::Call(call) => Item::Call { name: call.name, args: call.args, code: call.code },
        Action::Block(block) => Item::Block { flow: block.flow, code: block.code, lines: lines(block.lines) },
    }
}

/// The app block of the `.slate` file at `path`, as a settings layer: what
/// it says wins over slate.toml, and its `run` path is read from the file's
/// folder. None for any other file, or one without an app block, or one that
/// doesn't read (reading its tests says why).
pub fn app_layer(path: &Path) -> Option<Layer> {
    if !is_test_file(path) {
        return None;
    }
    let app = test_lang::parse(&std::fs::read_to_string(path).ok()?).ok()?.app?;
    let (program, args) = app.run.unzip();
    let app = AppFile {
        path: program,
        args,
        size: app.size.map(|size| format!("{}x{}", size.width, size.height)),
        port: app.port,
        shown: app.shown,
        reuse: app.reuse,
        env: (!app.env.is_empty()).then(|| app.env.into_iter().collect::<BTreeMap<_, _>>()),
    };
    Some(Layer { path: path.to_owned(), file: File { app, ..File::default() } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use slate::steps::Step;
    use slate::tree::Target;

    #[test]
    fn each_test_block_is_a_test_with_its_tags_lines_and_json_steps() {
        let text = "test \"one\" @smoke {\n  tap #send\n  record \"r\" as mp4\n  stop record \"r\"\n}\n\ntest \"two\" {\n  type \"hi\" into #m\n}\n";
        let tests = tests(Path::new("dir/a.slate"), text).unwrap();
        let [one, two] = &tests[..] else { panic!("{tests:?}") };
        assert_eq!(
            (one.name.as_str(), one.tags.as_slice(), one.file.as_str()),
            ("one", &["smoke".to_owned()][..], "dir/a.slate")
        );
        assert_eq!(one.lines.iter().map(|line| line.line).collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(one.lines[1].item, Item::Record { name: "r".into(), encoding: Some(Encoding::Mp4) });
        assert!(one.records());
        assert_eq!(
            one.expanded.as_deref().map(slate::steps::parse),
            Some(Ok(vec![Step::Press(Target::Id("send".into()))]))
        );
        assert_eq!(two.steps(), [Step::Focus(Target::Id("m".into())), Step::Type("hi".into())]);
        assert_eq!(two.lines.iter().map(|line| line.line).collect::<Vec<_>>(), [8, 8]);
    }

    #[test]
    fn problems_name_the_file_line_and_column() {
        let said = tests(Path::new("a.slate"), "test \"t\" {\n  wiggle\n  click\n}\n").unwrap_err();
        let lines: Vec<&str> = said.lines().collect();
        assert!(lines[0].starts_with("a.slate:2:3: `wiggle` isn't a step"), "{said}");
        assert_eq!(lines[1..3], ["    wiggle", "    ^"]);
        assert!(lines[3].starts_with("a.slate:3:8: expected a selector"), "{said}");
        assert!(tests(Path::new("a.slate"), "// nothing\n").unwrap_err().contains("no tests in it"));
    }

    #[test]
    fn the_app_block_is_a_layer_read_from_the_file_s_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.slate");
        let text = "app {\n  run \"bin/app\" \"--sample\"\n  size 800x500\n  env A \"1\"\n}\ntest \"t\" {\n}\n";
        std::fs::write(&path, text).unwrap();
        let layer = app_layer(&path).unwrap();
        assert_eq!(layer.path, path);
        assert_eq!(layer.file.app.path.as_deref(), Some("bin/app"));
        assert_eq!(layer.file.app.args, Some(vec!["--sample".to_owned()]));
        assert_eq!(layer.file.app.size.as_deref(), Some("800x500"));
        assert_eq!(layer.file.app.env, Some(BTreeMap::from([("A".to_owned(), "1".to_owned())])));
        std::fs::write(&path, "test \"t\" {\n}\n").unwrap();
        assert_eq!(app_layer(&path), None);
        assert_eq!(app_layer(&dir.path().join("t.json")), None);
    }
}
