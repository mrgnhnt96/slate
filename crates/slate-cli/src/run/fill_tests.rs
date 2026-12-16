//! `${…}`: a test's values filled into its lines as they play.

use std::path::Path;

use serde_json::json;

use super::flow_tests::{acts, played, server, steps, test};
use super::*;
use crate::config::{Source, Var};
use crate::fake::{Fake, Reply};

/// What each act asked of the app, as it went.
fn bodies(fake: &Fake) -> Vec<serde_json::Value> {
    fake.requests().iter().filter(|request| request.line() == "POST /act").map(|request| request.json()).collect()
}

#[test]
fn a_selector_takes_a_loop_s_value() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test("test \"t\" {\n  for i in 1..3 {\n    tap #row-${i}\n  }\n}\n");
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told}");
    assert_eq!(acts(&fake), ["tap row-1", "tap row-2", "tap row-3"]);
    assert_eq!(steps(&report)[0], ("for i = 1 › press \"row-1\"", Status::Passed));
}

#[test]
fn a_selector_takes_a_found_node_s_value() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test(
        "test \"t\" {\n  for row in find listitem in #inbox {\n    tap [label=\"${row.label}\"]\n    type \"${row.label}!\"\n  }\n}\n",
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told}");
    let bodies = bodies(&fake);
    assert_eq!(bodies.len(), 4, "{bodies:?} {told}");
    // Each row's label found that row again.
    assert_eq!(bodies[0], json!({"press": {"ref": 51}}));
    assert_eq!(bodies[1]["type"], "Lunch?!");
    assert_eq!(bodies[2], json!({"press": {"ref": 52}}));
    assert_eq!(bodies[3]["type"], "Invoice!");
}

#[test]
fn a_command_takes_each_value_as_data() {
    let fake = server(|_| Reply::json(200, json!({})));
    let tricky = r#"$(echo hacked) `echo too` 'single' \"double\" ; echo semi"#;
    let text = format!(
        "test \"t\" {{\n  let name = \"{tricky}\" + \"\\n\" + \"next line\"\n  let said = shell text \"printf %s ${{name}}\"\n  type said\n}}\n"
    );
    let test = test(&text);
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told}");
    let typed = bodies(&fake).pop().unwrap()["type"].as_str().unwrap().to_owned();
    assert_eq!(typed, "$(echo hacked) `echo too` 'single' \"double\" ; echo semi\nnext line");
}

#[test]
fn a_value_that_isn_t_text_fails_its_line() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test("test \"t\" {\n  let xs = [1, 2]\n  type \"${xs}\"\n}\n");
    let (report, _) = played(&fake, &test);
    assert_eq!(report.status, Status::Error);
    assert_eq!(steps(&report)[1], ("type \"${xs}\"", Status::Error));
    assert_eq!(report.problem.unwrap().message, "${xs}: a list isn't text: [1, 2]");

    let test = test_of("test \"t\" {\n  let id = \"a b\"\n  tap #row-${id} in #inbox\n}\n");
    let (report, _) = played(&fake, &test);
    assert!(report.problem.unwrap().message.contains("put it in quotes"));
    assert!(acts(&fake).is_empty());
}

/// [`test`], where a `test` of its own hides it.
fn test_of(text: &str) -> Test {
    test(text)
}

#[test]
fn a_name_takes_a_value_made_safe_for_a_file() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test("after each {\n  type \"${test.name}\"\n}\ntest \"tap, type and switch\" {\n  tap #send\n}\n");
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told}");
    assert_eq!(acts(&fake), ["tap send", "type tap, type and switch"]);

    let test = test_of("test \"t\" {\n  let name = \"a/b: c?\"\n  record \"${name}\"\n  stop record \"${name}\"\n}\n");
    let said: Vec<String> = test.report().steps.iter().map(|step| step.step.clone()).collect();
    assert_eq!(said[1], "record \"${name}\"");
    let Item::Fill { holes, item } = &test.lines[1].item else { panic!("{:?}", test.lines[1].item) };
    let mut values = Values::default();
    values.add(&holes[0], "a/b: c?".into());
    assert_eq!(item.filled(&values).unwrap(), Item::Record { name: "a-b- c-".into(), encoding: None });
}

#[test]
fn a_secret_stays_hidden_once_filled() {
    let vars = Vars(
        [(
            "password".to_owned(),
            Var {
                description: None,
                secret: true,
                env: "SLATE_VAR_PASSWORD".into(),
                value: Some(Set { value: "hunter2".into(), from: Source::Flag }),
            },
        )]
        .into(),
    );
    let text = vars.expand_slate("test \"t\" {\n  let p = \"${password}\"\n  type \"pw: ${p}\"\n}\n").unwrap();
    let test = crate::lang::tests(Path::new("t.slate"), &text, &mut crate::run::unexpanded).unwrap().remove(0);
    let fake = server(|_| Reply::json(200, json!({})));
    let out = tempfile::tempdir().unwrap();
    let redact = |text: &str| vars.redact(text);
    let mut reporter = Reporter::new(Format::Ndjson, Vec::new()).redacting(&redact);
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
    let mut report = play(
        &Client::new(fake.port, "t"),
        &test,
        out.path(),
        out.path(),
        &options,
        &mut reporter,
        &mut Around::alone(&mut || Span::Run),
    );
    assert_eq!(acts(&fake), ["type pw: hunter2"]);
    let told = String::from_utf8(reporter.into_inner()).unwrap();
    assert!(!told.contains("hunter2"), "{told}");
    assert!(told.contains("type \\\"pw: ***\\\""), "{told}");
    report.redact(&redact);
    assert!(!serde_json::to_string(&report).unwrap().contains("hunter2"));
}

#[test]
fn a_call_and_a_block_take_values_too() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test(
        "fn greet(who) {\n  type \"hi ${who}\"\n}\ntest \"t\" {\n  let n = 2\n  greet(\"#${n}\")\n  for i in 1..n {\n    tap #row-${i} timeout 2s\n  }\n}\n",
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told} {:?}", report.problem);
    assert_eq!(acts(&fake), ["type hi #2", "tap row-1", "tap row-2"]);
    let said: Vec<&str> = report.steps.iter().map(|step| step.step.as_str()).collect();
    assert_eq!(said[1], "greet(\"#2\") › type \"hi #2\"");
}

#[test]
fn an_if_s_branches_and_a_return_take_values_too() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test(
        r#"fn label(n) {
  return "row-${n}"
}
test "t" {
  let n = 2
  let name = label(n)
  if #${name} is visible {
    tap #never
  } else if name == "row-${n}" {
    tap #${name}
  } else {
    tap #never
  }
}
"#,
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told} {:?}", report.problem);
    assert_eq!(acts(&fake), ["tap row-2"]);
    let said: Vec<&str> = steps(&report).into_iter().map(|(step, _)| step).collect();
    assert!(said.contains(&r#"else if name == "row-2" › press "row-2""#), "{said:?}");
}

#[test]
fn a_command_s_env_and_input_take_values_as_they_are() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test(
        "test \"t\" {\n  let who = \"a'b $(x)\"\n  let said = shell text \"printf %s \\\"$NAME\\\"; cat\" env { NAME: \"hi ${who}\" } input \"/${who}\"\n  type said\n}\n",
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told} {:?}", report.problem);
    assert_eq!(bodies(&fake).pop().unwrap()["type"], "hi a'b $(x)/a'b $(x)");
}
