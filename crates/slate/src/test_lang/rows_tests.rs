//! `test "name ${u.name}" for u in <value> {`: a test played once per row.

use super::*;

fn read(text: &str) -> Result<File, Vec<Error>> {
    parse(text)
}

fn rows(text: &str) -> (Test, Rows) {
    let file = read(text).unwrap_or_else(|errors| panic!("{errors:?}"));
    let test = file.tests.into_iter().next().unwrap();
    let rows = test.rows.clone().expect("rows");
    (test, rows)
}

fn problems(text: &str) -> Vec<String> {
    match read(text) {
        Ok(file) => panic!("no problems in {text:?}: {file:?}"),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

#[test]
fn a_test_takes_its_rows_from_a_list() {
    let (test, rows) = rows(
        "test \"signs in as ${u.name}\" @smoke @login for u in [{name: \"ann\"}, {name: \"bo\"}] {\n  type \"${u.name}\" into #email\n  let who = u.name\n}\n",
    );
    assert_eq!(test.name, "signs in as ${u.name}");
    assert_eq!(test.tags, ["smoke", "login"]);
    assert_eq!(rows.var, "u");
    assert!(matches!(&rows.over, Over::Value(Expr::List(items)) if items.len() == 2), "{:?}", rows.over);
    assert_eq!(rows.holes.len(), 1);
    assert_eq!(rows.holes[0].code, "u.name");
    assert!(rows.name.contains(&rows.holes[0].token), "{}", rows.name);
}

#[test]
fn rows_come_from_a_file_a_command_or_a_range() {
    for over in [r#"file json "users.json""#, r#"shell json "seed users""#, "1..3"] {
        let (test, rows) = rows(&format!("test \"row\" for row in {over} {{\n  wait 1s\n}}\n"));
        assert_eq!(test.name, "row");
        assert!(rows.holes.is_empty());
        assert_eq!(rows.var, "row");
    }
    let (_, rows) = rows("test \"n ${n}\" for n in 1..3 {\n  wait 1s\n}\n");
    assert!(matches!(rows.over, Over::Range(..)));
}

#[test]
fn a_plain_test_has_no_rows() {
    let file = read("test \"t\" @a {\n  wait 1s\n}\n").unwrap();
    assert_eq!(file.tests[0].rows, None);
}

#[test]
fn rows_cant_read_the_tree() {
    for over in ["#rows", "row in #list", "find row", "[text(#title)]", "[count(row in #list)]"] {
        let said = problems(&format!("test \"t\" for r in {over} {{\n  wait 1s\n}}\n"));
        assert!(said.iter().any(|said| said.contains("before the app starts")), "{over}: {said:?}");
    }
}

#[test]
fn a_rows_name_says_only_its_item_or_a_run_variable() {
    let said = problems("test \"as ${v.name}\" for u in [1] {\n  wait 1s\n}\n");
    assert!(said.iter().any(|said| said.contains("`v`")), "{said:?}");
    // Without rows, the name's `${u}` names nothing.
    let said = problems("test \"as ${u}\" {\n  wait 1s\n}\n");
    assert!(said.iter().any(|said| said.contains("no such run variable")), "{said:?}");
}

#[test]
fn the_rows_value_cant_use_its_own_item() {
    let said = problems("test \"t\" for u in shell json \"seed ${u}\" {\n  wait 1s\n}\n");
    assert!(said.iter().any(|said| said.contains("each of its items")), "{said:?}");
}

#[test]
fn the_rows_item_is_named_like_a_loops() {
    let said = problems("test \"t\" for it in [1] {\n  wait 1s\n}\n");
    assert!(said.iter().any(|said| said.contains("language's own")), "{said:?}");
    let said = problems("fn f() {\n  wait 1s\n}\ntest \"t\" for f in [1] {\n  wait 1s\n}\n");
    assert!(said.iter().any(|said| said.contains("call the variable something else")), "{said:?}");
}

#[test]
fn the_rows_item_is_known_only_in_its_test() {
    let said = problems("test \"a\" for u in [1] {\n  wait 1s\n}\ntest \"b\" {\n  let x = u\n}\n");
    assert!(said.iter().any(|said| said.starts_with("5:")), "{said:?}");
}

#[test]
fn rows_need_the_tests_brace() {
    let said = problems("test \"t\" for u in [1]\n  wait 1s\n}\n");
    assert!(said.iter().any(|said| said.contains("end the line with {")), "{said:?}");
}

#[test]
fn two_tests_cant_share_a_template() {
    let said =
        problems("test \"as ${u}\" for u in [1] {\n  wait 1s\n}\ntest \"as ${u}\" for u in [2] {\n  wait 1s\n}\n");
    assert!(said.iter().any(|said| said.starts_with("4:")), "{said:?}");
}

#[test]
fn a_tests_rows_come_before_the_before_all_values_its_lines_see() {
    let (test, _) = rows(
        "before all {\n  let seeded = [1, 2]\n}\n\ntest \"t ${n}\" for n in [1] {\n  type \"${seeded[0]} ${n}\"\n  log seeded\n}\n",
    );
    assert_eq!(test.lines.len(), 2);
    let said = problems("before all {\n  let seeded = [1, 2]\n}\n\ntest \"t ${n}\" for n in seeded {\n  wait 1s\n}\n");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("5:") && said[0].contains("before the before all blocks run"), "{said:?}");
    rows("before all {\n  let seeded = [1]\n}\n\ntest \"t ${n}\" for n in file json \"seeded.json\" {\n  wait 1s\n}\n");
    let said =
        problems("before all {\n  let seeded = [1, 2]\n}\n\ntest \"t ${seeded}\" for seeded in [1] {\n  wait 1s\n}\n");
    assert!(said[0].contains("the tests only read it"), "{said:?}");
}
