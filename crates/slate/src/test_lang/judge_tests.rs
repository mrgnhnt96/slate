//! What checks judge: the screen, not a script's values.

use super::*;

struct Files(Vec<(&'static str, &'static str)>);

impl Loader for Files {
    fn load(&mut self, _from: &str, path: &str) -> Result<Source, String> {
        let (name, text) = self.0.iter().find(|(name, _)| *name == path).ok_or(format!("no file {path}"))?;
        Ok(Source { name: (*name).to_owned(), text: (*text).to_owned() })
    }
}

/// The problems with these files, the first one run, as `line:column: message`.
fn said(text: &str, files: Vec<(&'static str, &'static str)>) -> Vec<String> {
    match parse_with("t.slate", text, None, &mut Files(files)) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

fn lines(lines: &str) -> Vec<String> {
    said(&format!("test \"t\" {{\n{lines}\n}}\n"), vec![])
}

#[test]
fn a_script_value_as_the_subject_is_told_with_its_fix() {
    assert_eq!(
        lines("  let r = http get \"http://localhost\"\n  expect r.status == 200"),
        ["3:3: this judges a script value, not the screen: check it with assume r.status == 200"]
    );
    assert_eq!(
        lines("  let u = { age: 3 }\n  wait for u.age > 2 within 1s"),
        ["3:3: this judges a script value, not the screen: check it with assume u.age > 2"]
    );
    assert_eq!(
        lines("  expect 3 == count(row)"),
        ["2:3: this judges a script value, not the screen: swap the sides, so the screen's value is on the left"]
    );
    for line in [
        "  expect env(\"HOME\") is not empty",
        "  expect shell text \"date\" contains \"2026\"",
        "  expect file json \"a.json\" | count == 2",
        "  let badge = text(#badge)\n  expect shell text \"echo ${badge}\" == badge",
        "  for x in file json \"a.json\" {\n    expect x == 1\n  }",
        "  let n = 1\n  expect \"${n}\" == \"1\"",
    ] {
        assert_eq!(lines(line).len(), 1, "{line}");
    }
}

#[test]
fn what_any_part_reads_from_the_screen_is_the_screen_s() {
    for line in [
        "  expect number(#badge) - 1 == 2",
        "  let n = number(#badge)\n  expect n + 1 == 3",
        "  let mail = find row { dots: count(#dot) }\n  expect mail | filter .dots > 0 | count == 1",
        "  for row in find row { label: text(#label) } {\n    expect row.label != \"\"\n  }",
        "  let t = text(#title)\n  expect \"${t}!\" == \"Hi!\"",
        "  let box = node(#slider)\n  expect box.frame.width > 0",
        "  expect number(#badge) == env(\"N\")",
    ] {
        assert_eq!(lines(line), Vec::<String>::new(), "{line}");
    }
}

#[test]
fn calls_are_followed() {
    let screen =
        "fn title() {\n  return text(#title)\n}\ntest \"t\" {\n  let shown = title()\n  expect shown == \"Hi\"\n}\n";
    assert_eq!(said(screen, vec![]), Vec::<String>::new());

    let script = "fn verify(n) {\n  expect n == 1\n}\ntest \"t\" {\n  verify(1)\n}\n";
    assert_eq!(
        said(script, vec![]),
        ["2:3: this judges a script value (as called on line 5), not the screen: check it with assume n == 1"]
    );
    let shown = "fn verify(n) {\n  expect n == 1\n}\ntest \"t\" {\n  verify(count(row))\n}\n";
    assert_eq!(said(shown, vec![]), Vec::<String>::new());

    let imported = said(
        "import \"lib.slate\"\ntest \"t\" {\n  verify()\n}\n",
        vec![("lib.slate", "fn verify() {\n  expect 1 == 2\n}\n")],
    );
    assert_eq!(imported.len(), 1, "{imported:?}");
    assert!(imported[0].starts_with("3:3: lib.slate:2: this judges a script value"), "{imported:?}");

    // One nothing calls still has its own.
    assert_eq!(said("fn verify(n) {\n  expect n == 1\n  expect 1 == 1\n}\n", vec![]).len(), 1);
}

#[test]
fn a_state_read_as_a_value_is_the_state_check() {
    let fix = |write: &str| format!("this reads a state as a value, so nothing looks at the screen: write {write}");
    assert_eq!(lines("  expect node(#row-3).selected == true"), [format!("2:3: {}", fix("expect #row-3 is selected"))]);
    assert_eq!(
        lines("  let row = node(#row-3)\n  wait for row.checked == false"),
        [format!("3:3: {}", fix("wait for #row-3 is not checked"))]
    );
}

#[test]
fn assume_takes_a_script_s_values_only() {
    assert_eq!(lines("  let n = 1\n  assume n between 0 and 2\n  assume [n] is not empty"), Vec::<String>::new());
    let told = |check: &str| format!("assume checks a script value, and this reads the screen: write expect {check}");
    assert_eq!(lines("  assume count(row) == 3"), [format!("2:3: {}", told("count(row) == 3"))]);
    let said = lines("  assume #row is visible");
    assert_eq!(said, [format!("2:10: {}", told("#row is visible"))]);
}
