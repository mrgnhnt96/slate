//! A data-driven test, `test "signs in as ${u.name}" for u in users {`: one
//! test of each row of its data, made before any test plays.

use super::*;

/// What a test's rows can't do: no app is up when they're worked out.
const NO_TREE: &str = "a test's rows are worked out before the app starts, so they can't read its tree";

/// `tests` with each data-driven one made a test of each of its rows, in
/// its place. Its value is worked out here, once for the run: a `shell` in
/// it runs before any test, in the test file's folder, with the run's seed
/// for its `fake` values. A row's name is the test's with its `${…}` filled
/// from the row, or `name [0]`, `name [1]` without any; two tests of a file
/// can't end up with one name.
pub(super) fn expand(tests: Vec<Test>, seed: u64, secrets: &[Vars]) -> Result<Vec<Test>, Exit> {
    let mut made = Vec::new();
    let mut problems = Vec::new();
    for test in tests {
        let (Some(rows), None) = (test.rows.clone(), &test.row) else {
            made.push(test);
            continue;
        };
        match each(&test, &rows, seed, secrets) {
            Ok(each) => made.extend(each),
            Err(problem) => problems.push(format!("{}:{}: test {:?}: {problem}", test.file, rows.line, test.name)),
        }
    }
    problems.extend(clashes(&made));
    if !problems.is_empty() {
        return Err(Exit::parse(problems.join("\n")));
    }
    Ok(made)
}

/// The test of each of `rows`' items.
fn each(test: &Test, rows: &Rows, seed: u64, secrets: &[Vars]) -> Result<Vec<Test>, String> {
    let template = test.template.clone().unwrap_or_else(|| test.name.clone());
    let mut scope = Scope::new(seed, &template, &test.path).hiding(secrets);
    let mut tree = || Err(Problem::error(NO_TREE));
    let items = items(&rows.over, "a test's rows go", &mut |expr| scope.eval(expr, &mut tree))
        .map_err(|problem| problem.message)?;
    if items.is_empty() {
        return Err("its rows are an empty list, so it has no tests to play".into());
    }
    let mut made = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        let name = if rows.holes.is_empty() {
            format!("{template} [{index}]")
        } else {
            scope.set(&rows.var, item.clone());
            let mut values = Values::default();
            for hole in &rows.holes {
                let text = scope
                    .eval(&hole.path, &mut tree)
                    .and_then(|value| value.text())
                    .map_err(|problem| format!("row {index}: {}: {}", hole.written(), problem.message))?;
                values.add(hole, text);
            }
            values.name(&rows.name).trim().to_owned()
        };
        if name.is_empty() {
            return Err(format!("row {index}'s name is empty; put a value that names it in the test's name"));
        }
        made.push(Test { name, template: Some(template.clone()), row: Some((rows.var.clone(), item)), ..test.clone() });
    }
    Ok(made)
}

/// Each name two tests of one file have, where one is a row: a row's test
/// is told apart from the others by its name alone.
fn clashes(tests: &[Test]) -> Vec<String> {
    let mut problems = Vec::new();
    for (index, test) in tests.iter().enumerate() {
        let Some(first) = tests[..index].iter().find(|other| other.file == test.file && other.name == test.name) else {
            continue;
        };
        let Some(template) = test.template.as_ref().or(first.template.as_ref()) else {
            continue;
        };
        let line = test.rows_line().or(first.rows_line()).unwrap_or_default();
        problems.push(format!(
            "{}:{line}: test {template:?}: two tests are called {:?}; put a value that tells its rows apart in its name, like ${{row.id}}",
            test.file, test.name
        ));
    }
    problems
}

impl Test {
    /// The line a data-driven test's `test` is on.
    fn rows_line(&self) -> Option<usize> {
        self.rows.as_ref().map(|rows| rows.line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Vec<Test> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rows.slate");
        std::fs::write(&path, text).unwrap();
        std::fs::write(dir.path().join("users.json"), r#"[{"name": "ann"}, {"name": "bo/b"}]"#).unwrap();
        let tests = read_all(&[path]).unwrap_or_else(|exit| panic!("{}", exit.message));
        let made = expand(tests, 7, &[]).unwrap_or_else(|exit| panic!("{}", exit.message));
        drop(dir);
        made
    }

    fn problem(text: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rows.slate");
        std::fs::write(&path, text).unwrap();
        let tests = read_all(&[path]).unwrap_or_else(|exit| panic!("{}", exit.message));
        expand(tests, 7, &[]).map(|made| panic!("no problem: {made:?}")).unwrap_err().message
    }

    fn names(tests: &[Test]) -> Vec<&str> {
        tests.iter().map(|test| test.name.as_str()).collect()
    }

    #[test]
    fn a_test_is_played_once_per_row_named_from_it() {
        let tests = read(
            "test \"signs in as ${u.name}\" @smoke for u in [{name: \"ann\"}, {name: \"bo\"}] {\n  type \"${u.name}\" into #email\n}\ntest \"plain\" {\n  wait 1s\n}\n",
        );
        assert_eq!(names(&tests), ["signs in as ann", "signs in as bo", "plain"]);
        for test in &tests[..2] {
            assert_eq!(test.template.as_deref(), Some("signs in as ${u.name}"));
            assert_eq!(test.tags, ["smoke"]);
        }
        assert_eq!(tests[0].row, Some(("u".to_owned(), Held::Record(vec![("name".into(), Held::Text("ann".into()))]))));
        assert_eq!((tests[2].template.as_ref(), tests[2].row.as_ref()), (None, None));
    }

    #[test]
    fn a_row_without_a_value_in_the_name_goes_by_its_index() {
        let tests = read("test \"counts\" for n in 1..3 {\n  wait 1s\n}\n");
        assert_eq!(names(&tests), ["counts [0]", "counts [1]", "counts [2]"]);
        assert_eq!(tests[2].row, Some(("n".to_owned(), Held::Number(3.))));
    }

    #[test]
    fn rows_come_from_a_file_and_a_command_once() {
        let tests = read("test \"as ${u.name}\" for u in file json \"users.json\" {\n  wait 1s\n}\n");
        // A name is made safe for a folder.
        assert_eq!(names(&tests), ["as ann", "as bo-b"]);
        let tests = read(
            "test \"as ${u}\" for u in shell json \"echo x >> ran; echo '[1, 2]'\" {\n  wait 1s\n}\ntest \"ran ${n}\" for n in shell json \"echo [$(wc -l < ran)]\" {\n  wait 1s\n}\n",
        );
        assert_eq!(names(&tests), ["as 1", "as 2", "ran 1"]);
    }

    #[test]
    fn rows_that_name_two_tests_alike_are_a_problem() {
        let said = problem("test \"as ${u.role}\" for u in [{role: \"a\"}, {role: \"a\"}] {\n  wait 1s\n}\n");
        assert!(said.contains("rows.slate:1: test \"as ${u.role}\": two tests are called \"as a\""), "{said}");
        let said = problem("test \"as a\" {\n  wait 1s\n}\ntest \"as ${u}\" for u in [\"a\"] {\n  wait 1s\n}\n");
        assert!(said.contains("rows.slate:4: test \"as ${u}\": two tests are called \"as a\""), "{said}");
    }

    #[test]
    fn rows_must_be_a_list_with_items() {
        let said = problem("test \"t\" for u in shell json \"echo 3\" {\n  wait 1s\n}\n");
        assert!(said.contains("rows.slate:1: test \"t\": a test's rows go over a list, not 3"), "{said}");
        let said = problem("test \"t\" for u in [] {\n  wait 1s\n}\n");
        assert!(said.contains("an empty list"), "{said}");
        let said = problem("test \"t ${u.nope}\" for u in [{name: \"a\"}] {\n  wait 1s\n}\n");
        assert!(said.contains("row 0: ${u.nope}"), "{said}");
    }

    #[test]
    fn a_name_finds_a_rows_test_by_its_template() {
        let tests =
            read("test \"as ${u}\" for u in [\"ann\", \"bo\"] {\n  wait 1s\n}\ntest \"other\" {\n  wait 1s\n}\n");
        let picked =
            |name: &str| names(&picked(tests.clone(), &[], &[], &[name.to_owned()]).unwrap()).join(",").to_owned();
        assert_eq!(picked("as ${u}"), "as ann,as bo");
        assert_eq!(picked("as bo"), "as bo");
        assert_eq!(picked("other"), "other");
    }

    #[test]
    fn a_row_plays_with_its_item_and_says_its_template() {
        use super::super::flow_tests::{acts, server};
        use crate::fake::Reply;
        let tests = read(
            "after each {\n  type \"${test.name}\"\n}\ntest \"as ${u.name}\" for u in [{name: \"ann\"}, {name: \"bo\"}] {\n  type \"${u.name}\"\n  let n = u.name\n}\n",
        );
        let fake = server(|_| Reply::json(200, serde_json::json!({})));
        let out = tempfile::tempdir().unwrap();
        let options = Options {
            shots: Shots::Never,
            record: false,
            encoding: Encoding::Gif,
            ffmpeg: None,
            update_baselines: false,
            debug: None,
            walk: None,
            seed: 0,
            secrets: Vec::new(),
            settle: None,
        };
        let mut reporter = Reporter::new(crate::report::Format::Ndjson, Vec::new());
        let client = Client::new(fake.port, "t");
        let reports: Vec<TestReport> = tests
            .iter()
            .map(|test| {
                play(
                    &client,
                    test,
                    out.path(),
                    out.path(),
                    &options,
                    &mut reporter,
                    &mut Around::alone(&mut || Span::Run),
                )
            })
            .collect();
        let told = String::from_utf8(reporter.into_inner()).unwrap();
        assert_eq!(acts(&fake), ["type ann", "type as ann", "type bo", "type as bo"], "{told}");
        for report in &reports {
            assert_eq!(report.status, Status::Passed, "{told}");
            assert_eq!(report.template.as_deref(), Some("as ${u.name}"));
            let json = serde_json::to_value(report).unwrap();
            assert_eq!(json["template"], "as ${u.name}");
        }
        let started: Vec<serde_json::Value> = told
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|event| event["event"] == "test")
            .collect();
        assert_eq!(started.len(), 2, "{told}");
        assert_eq!(started[1]["name"], "as bo");
        assert_eq!(started[1]["template"], "as ${u.name}");
        let ended = told.lines().find(|line| line.contains(r#""test_end""#)).unwrap_or_default();
        assert!(ended.contains(r#""template":"as ${u.name}""#), "{ended}");
    }

    #[test]
    fn a_run_plays_the_rows_of_the_tests_its_tags_and_names_pick() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.slate"), dir.path().join("b.slate"));
        std::fs::write(
            &a,
            "test \"as ${u}\" @smoke for u in [\"ann\", \"bo\"] {\n  wait 1s\n}\ntest \"seeded\" @slow for u in shell json \"exit 3\" {\n  wait 1s\n}\n",
        )
        .unwrap();
        std::fs::write(&b, "test \"as ann\" @smoke {\n  wait 1s\n}\n").unwrap();
        let tests = read_all(&[a, b]).unwrap();
        let owned = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect::<Vec<_>>();
        let play = |tags: &[&str], names: &[&str]| {
            to_play(tests.clone(), &owned(tags), &[], &owned(names), 7, &[])
                .map(|tests| tests.into_iter().map(|test| test.name).collect::<Vec<_>>())
        };
        // `-t` with the name as written, as the editor runs it, finds each row;
        // a test of another file with a row's name gets a folder of its own.
        assert_eq!(play(&["smoke"], &["as ${u}"]).unwrap(), ["as ann", "as bo"]);
        assert_eq!(play(&["smoke"], &[]).unwrap(), ["as ann", "as bo", "as ann-2"]);
        assert_eq!(play(&["smoke"], &["AS BO"]).unwrap(), ["as bo"]);
        // A test the tags leave out doesn't run its command.
        assert!(play(&[], &[]).unwrap_err().message.contains("a.slate:4: test \"seeded\""));
    }
}
