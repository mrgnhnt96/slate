//! `${…}`: a test's values in text, selectors and commands.

use super::*;
use crate::steps::{self, Step};

/// No imports; the run variables given.
struct Run(RunVars);

impl Loader for Run {
    fn load(&mut self, _from: &str, path: &str) -> Result<Source, String> {
        Err(format!("no file {path}"))
    }

    fn run_vars(&mut self, _name: &str) -> RunVars {
        self.0.clone()
    }
}

fn read(text: &str, run: &[&str]) -> Result<File, Vec<Error>> {
    let run = RunVars::Known(run.iter().map(|name| (*name).to_owned()).collect());
    parse_with("t.slate", text, None, &mut Run(run))
}

fn problems(text: &str, run: &[&str]) -> Vec<String> {
    match read(text, run) {
        Ok(_) => panic!("no problems in {text:?}"),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

/// The test's lines, read.
fn lines(body: &str) -> Vec<Line> {
    let text = format!("test \"t\" {{\n{body}\n}}\n");
    let file = read(&text, &["user"]).unwrap_or_else(|errors| panic!("{errors:?}"));
    file.tests.into_iter().next().unwrap().lines
}

fn fill(line: &Line) -> &Fill {
    match &line.action {
        Action::Fill(fill) => fill,
        other => panic!("not filled: {other:?}"),
    }
}

/// The values, by the code of each hole.
fn values(fill: &Fill, values: &[(&str, &str)]) -> Values {
    let mut filled = Values::default();
    for hole in &fill.holes {
        let (_, value) = values.iter().find(|(code, _)| *code == hole.code).unwrap_or_else(|| panic!("{}", hole.code));
        filled.add(hole, (*value).to_owned());
    }
    filled
}

fn step(fill: &Fill, with: &[(&str, &str)]) -> Result<Step, String> {
    match values(fill, with).action(&fill.action)? {
        Action::Step(step) => Ok(step),
        other => panic!("not a step: {other:?}"),
    }
}

#[test]
fn a_value_goes_into_typed_text_and_a_selector() {
    let lines = lines("  let name = \"Ada\"\n  type \"Hi ${name}!\"\n  click #row-${name}\n  click [id=\"${name}\"]");
    assert!(matches!(lines[0].action, Action::Value(_)));
    let typed = fill(&lines[1]);
    assert_eq!(typed.holes[0].path, Expr::Var("name".into()));
    assert_eq!(typed.holes[0].written(), "${name}");
    assert_eq!(step(typed, &[("name", "Ada")]).unwrap(), Step::Type("Hi Ada!".into()));

    let tap = step(fill(&lines[2]), &[("name", "Ada")]).unwrap();
    assert_eq!(tap, steps::parse(r##"[{"click": "row-Ada"}]"##).unwrap().remove(0));
    // In quotes, any text: its quotes are the value's, not the selector's.
    let tap = step(fill(&lines[3]), &[("name", "a \"b\" ] c")]).unwrap();
    assert_eq!(tap, steps::parse(r##"[{"click": {"select": "[id=\"a \\\"b\\\" ] c\"]"}}]"##).unwrap().remove(0));
}

#[test]
fn a_bare_value_in_a_selector_is_a_name_or_a_number() {
    let lines = lines("  let n = 1\n  click text in #row-${n}");
    let fill = fill(&lines[1]);
    assert!(step(fill, &[("n", "3")]).is_ok());
    let error = step(fill, &[("n", "a b")]).unwrap_err();
    assert!(error.contains("put it in quotes, like [id=\"${n}\"]"), "{error}");
}

#[test]
fn a_selector_takes_a_value_in_a_for_loop() {
    let lines = lines(
        "  for i in 1..5 {\n    click #row-${i}\n  }\n  for row in find row in #list {\n    click [id=\"${row.id}\"]\n    expect text \"${row.label}\"\n  }",
    );
    let Action::Block(block) = &lines[0].action else { panic!("{:?}", lines[0].action) };
    let tap = step(fill(&block.lines[0]), &[("i", "2")]).unwrap();
    assert_eq!(tap, steps::parse(r##"[{"click": "row-2"}]"##).unwrap().remove(0));

    let Action::Block(block) = &lines[1].action else { panic!("{:?}", lines[1].action) };
    let tap = fill(&block.lines[0]);
    assert_eq!(tap.holes[0].path, Expr::Field(Box::new(Expr::Var("row".into())), "id".into()));
    assert!(format!("{:?}", step(tap, &[("row.id", "item 7")]).unwrap()).contains("item 7"));
    assert_eq!(fill(&block.lines[1]).holes[0].code, "row.label");
}

#[test]
fn a_hole_is_a_name_its_fields_and_its_indexes() {
    let lines = lines(
        "  let users = [{ id: 1 }]\n  let i = 0\n  type \"${users[0].id} ${users[-1]} ${users[i]} ${users[0][\\\"id\\\"]} ${users[0..1]}\"",
    );
    let holes: Vec<String> = fill(&lines[2]).holes.iter().map(|hole| format!("{:?}", hole.path)).collect();
    assert_eq!(holes.len(), 5);
    assert!(holes[0].starts_with("Field(Index(Var(\"users\"), Number(0.0))"), "{holes:?}");
    assert!(holes[1].contains("Number(-1.0)"), "{holes:?}");
    assert!(holes[2].contains("Var(\"i\")"), "{holes:?}");
    assert!(holes[3].contains("Text(\"id\")"), "{holes:?}");
    assert!(holes[4].starts_with("Slice("), "{holes:?}");
}

#[test]
fn a_hole_holds_nothing_worked_out() {
    let errors = problems("test \"t\" {\n  let n = 1\n  type \"${n + 1}\"\n}\n", &[]);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].starts_with("3:9: ${n + 1}: ${…} holds a name and its fields"), "{errors:?}");
    let errors = problems("test \"t\" {\n  type \"${}\"\n}\n", &[]);
    assert!(errors[0].contains("say which value"), "{errors:?}");
    let errors = problems("test \"t\" {\n  type \"${name\"\n}\n", &[]);
    assert!(errors[0].starts_with("2:9: this ${ has no closing }"), "{errors:?}");
}

#[test]
fn a_name_the_lines_before_don_t_have_is_a_problem() {
    let errors = problems("test \"t\" {\n  type \"${name}\"\n  let name = \"a\"\n}\n", &[]);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].starts_with("2:9: ${name}: `name` isn't known here"), "{errors:?}");
    assert!(errors[0].contains("[vars.name] in slate.toml"), "{errors:?}");

    let errors = problems("test \"t\" {\n  let users = []\n  type \"${users[i]}\"\n}\n", &[]);
    assert!(errors[0].contains("`i` isn't known here"), "{errors:?}");

    // A loop's name is known in its block, not before it.
    let errors = problems("test \"t\" {\n  click #row-${i}\n  for i in 1..2 {\n  }\n}\n", &[]);
    assert!(errors[0].starts_with("2:14: ${i}"), "{errors:?}");
}

#[test]
fn a_run_variable_stays_as_written() {
    let lines = lines("  type \"${user}\"");
    let fill = fill(&lines[0]);
    assert_eq!(fill.holes[0].path, Expr::Text("${user}".into()));

    let errors = problems("test \"t\" {\n  type \"${user.name}\"\n}\n", &["user"]);
    assert!(errors[0].contains("`user` is a run variable, text with no fields"), "{errors:?}");

    // Read without its variables, a name the test doesn't have may be one.
    let file = parse_with("t.slate", "test \"t\" {\n  type \"${anything}\"\n}\n", None, &mut Run(RunVars::Any));
    assert!(file.is_ok(), "{file:?}");
}

#[test]
fn a_variable_can_t_have_a_run_variable_s_name() {
    for text in [
        "test \"t\" {\n  let port = 1\n}\n",
        "test \"t\" {\n  for port in 1..2 {\n  }\n}\n",
        "fn f(port) {\n}\ntest \"t\" {\n}\n",
    ] {
        let errors = problems(text, &["port"]);
        assert!(errors.iter().any(|error| error.contains("a run variable")), "{text:?}: {errors:?}");
    }
}

#[test]
fn a_test_s_values_go_only_in_its_lines() {
    let errors = problems("app {\n  run \"app\" \"${nope}\"\n}\ntest \"t ${nope}\" {\n}\n", &["user"]);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors[0].starts_with("2:14: ${nope}: no such run variable"), "{errors:?}");

    // A run variable left as written stays for the run to fill.
    let file = read("test \"as ${user}\" {\n}\n", &["user"]).unwrap();
    assert_eq!(file.tests[0].name, "as ${user}");
}

#[test]
fn two_dollars_are_one() {
    let lines = lines("  type \"$$5 and $${x}\"");
    let Action::Step(Step::Type(text)) = &lines[0].action else { panic!("{:?}", lines[0].action) };
    assert_eq!(text, "$5 and ${x}");
}

#[test]
fn a_regex_takes_only_a_run_variable() {
    let errors = problems("test \"t\" {\n  let n = 1\n  expect #a matches /a${n}/\n}\n", &[]);
    assert!(errors[0].contains("${n} can't go in a regex"), "{errors:?}");
}

#[test]
fn a_hole_where_a_value_goes_says_to_write_the_name() {
    let errors = problems("test \"t\" {\n  let n = 1\n  let m = ${n}\n}\n", &[]);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].starts_with("3:11: "), "{errors:?}");
    assert!(errors[0].contains("write n itself"), "{errors:?}");
    assert!(!errors[0].contains("slatehole"), "{errors:?}");
}

#[test]
fn a_column_after_a_hole_is_the_one_written() {
    let errors = problems("test \"t\" {\n  let n = 1\n  type \"${n}\" nonsense\n}\n", &[]);
    assert!(errors[0].starts_with("3:15: "), "{errors:?}");
}

#[test]
fn a_shell_command_takes_each_value_as_one_word() {
    let lines = lines("  let name = \"a\"\n  let out = shell text \"echo ${name}\"");
    let fill = fill(&lines[1]);
    let tricky = "$(rm -rf ~) 'quoted' \"double\"\nnext line";
    let Action::Value(eval) = values(fill, &[("name", tricky)]).action(&fill.action).unwrap() else { panic!() };
    let values::Statement::Let { value: Expr::Shell { command, .. }, .. } = eval.statement else { panic!() };
    assert_eq!(command, "echo '$(rm -rf ~) '\\''quoted'\\'' \"double\"\nnext line'");
    let said = std::process::Command::new("sh").arg("-c").arg(&command).output().unwrap();
    assert_eq!(String::from_utf8(said.stdout).unwrap(), format!("{tricky}\n"));
}

#[test]
fn a_name_takes_a_value_made_safe_for_a_file() {
    let text = "after each {\n  shot \"${test.name} end\"\n}\ntest \"tap, type and switch\" {\n  tap #a\n}\n";
    let file = read(text, &[]).unwrap_or_else(|errors| panic!("{errors:?}"));
    let fill = fill(&file.hooks[0].lines[0]);
    let shot = step(fill, &[("test.name", "tap, type and switch")]).unwrap();
    assert_eq!(shot, Step::Shot("tap- type and switch end".into()));
    let shot = step(fill, &[("test.name", "../up/../and away")]).unwrap();
    assert_eq!(shot, Step::Shot("-.-up-..-and away end".into()));

    let errors = problems("test \"t\" {\n  shot \"${test.name}\"\n}\n", &[]);
    assert!(errors[0].contains("`test` isn't known here"), "{errors:?}");
}

#[test]
fn each_branch_of_an_if_fills_its_own_values() {
    let read =
        lines("  let n = 2\n  if #row-${n} {\n    let m = 3\n  } else if \"x\" == \"row-${n}\" {\n    tap #a\n  }");
    let Action::Block(chain) = &read[1].action else { panic!("{:?}", read[1].action) };
    assert_eq!(chain.flow, Flow::If);
    for branch in &chain.lines {
        let fill = fill(branch);
        assert_eq!(fill.holes.len(), 1);
        assert!(matches!(&*fill.action, Action::Block(Block { flow: Flow::Branch(Some(_)), .. })));
    }

    // A branch's let isn't one of the next branch's values.
    let said = problems("test \"t\" {\n  if #a {\n    let m = 3\n  } else if #row-${m} {\n    tap #a\n  }\n}\n", &[]);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("4:"), "{said:?}");
    assert!(said[0].contains("${m}"), "{said:?}");
}

#[test]
fn a_url_takes_a_value_as_it_is_before_its_path_and_encoded_after() {
    // The request filled in with `with`.
    let request = |body: &str, with: &[(&str, &str)]| {
        let read = lines(body);
        let hole = fill(read.last().unwrap());
        let Action::Value(eval) = values(hole, with).action(&hole.action).unwrap() else { panic!() };
        let values::Statement::Let { value, .. } = eval.statement else { panic!() };
        value
    };
    let Expr::Http { url, headers, timeout, .. } = request(
        "  let base = \"a\"\n  let id = \"a\"\n  \
         let r = http get \"${base}/users/${id}?q=${id}#${id}\" headers { \"X-${id}\": \"Bearer ${id}\" } timeout 5s",
        &[("base", "http://localhost:8080/api"), ("id", "a b/c&d=é")],
    ) else {
        panic!()
    };
    let encoded = "a%20b%2Fc%26d%3D%C3%A9";
    assert_eq!(url, format!("http://localhost:8080/api/users/{encoded}?q={encoded}#{encoded}"));
    // A header takes it as it is; the request's own timeout isn't the line's.
    assert_eq!(headers[0].0, "X-a b/c&d=é");
    assert_eq!(headers[0].1, Expr::Text("Bearer a b/c&d=é".into()));
    assert_eq!(timeout, Some(5000));
    // A port before the path goes in as it is.
    let Expr::Http { url, .. } =
        request("  let port = 1\n  let r = http get \"http://localhost:${port}/x/${port}\"", &[("port", "80 80")])
    else {
        panic!()
    };
    assert_eq!(url, "http://localhost:80 80/x/80%2080");
}
