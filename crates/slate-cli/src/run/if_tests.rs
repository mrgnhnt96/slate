//! `if`, `else if` and `else` blocks as they play.

use std::time::{Duration, Instant};

use serde_json::json;

use super::flow_tests::{acts, debugged, played, server, steps, stops, test};
use super::*;
use crate::fake::Reply;

/// The fake app's tree has `#send` and `#inbox`, with two rows, and no
/// `#banner`.
fn fake() -> crate::fake::Fake {
    server(|_| Reply::json(200, json!({})))
}

#[test]
fn the_first_branch_that_holds_plays_and_the_report_says_which() {
    let fake = fake();
    let test = test(
        r#"test "t" {
  let n = 2
  if #banner is visible {
    tap #close
  } else if n > 1 {
    tap #send
  } else {
    tap #never
  }
  if #send is visible {
    tap #first
  } else {
    tap #never
  }
  if count(row in #inbox) > 5 {
    tap #never
  }
  if #banner {
    tap #never
  } else {
    tap #last
  }
}
"#,
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told}");
    assert_eq!(acts(&fake), ["tap send", "tap first", "tap last"]);
    let said: Vec<&str> = steps(&report).into_iter().map(|(step, _)| step).collect();
    assert_eq!(
        said,
        [
            "let n = 2 → 2",
            r#"else if n > 1 › press "send""#,
            r#"if #send is visible › press "first""#,
            r#"else › press "last""#
        ]
    );
    assert!(told.contains(r#"else if n > 1 › press "send""#), "{told}");
}

#[test]
fn a_check_that_does_not_hold_is_no_and_within_waits_for_it() {
    let fake = fake();
    // A value read from a node that isn't there is no, not a failure.
    let read = test("test \"t\" {\n  if text(#banner) == \"hi\" {\n    tap #never\n  }\n  tap #send\n}\n");
    let (report, told) = played(&fake, &read);
    assert_eq!(report.status, Status::Passed, "{told}");
    assert_eq!(acts(&fake), ["tap send"]);

    let fake = self::fake();
    let started = Instant::now();
    let waits = test("test \"t\" {\n  if #banner within 600ms {\n    tap #never\n  }\n}\n");
    let (report, told) = played(&fake, &waits);
    assert_eq!(report.status, Status::Passed, "{told}");
    assert!(started.elapsed() >= Duration::from_millis(600), "{:?}", started.elapsed());
    let reads = fake.requests().iter().filter(|request| request.line() == "GET /tree").count();
    assert!(reads > 1, "it reads the tree again while it waits: {reads}");

    // Without within it reads once.
    let fake = self::fake();
    let started = Instant::now();
    played(&fake, &test_once());
    assert!(started.elapsed() < Duration::from_millis(500), "{:?}", started.elapsed());
    assert_eq!(fake.requests().iter().filter(|request| request.line() == "GET /tree").count(), 1);
}

fn test_once() -> Test {
    test("test \"t\" {\n  if #banner {\n    tap #never\n  }\n}\n")
}

#[test]
fn a_condition_that_cannot_be_worked_out_is_the_if_s_problem() {
    let fake = fake();
    let test = test("test \"t\" {\n  let name = \"ann\"\n  if name > 2 {\n    tap #never\n  }\n  tap #send\n}\n");
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Error, "{told}");
    assert!(acts(&fake).is_empty());
    assert_eq!(steps(&report)[1], ("if name > 2", Status::Error));
    assert_eq!(report.failed_step, Some(2));
}

#[test]
fn a_failed_step_in_a_branch_fails_the_test_and_its_on_error_plays() {
    let fake = server(|body| match body.get("press").and_then(|node| node.as_str()) {
        Some("gone") => Reply::error(404, "no_node", "no node is \"gone\""),
        _ => Reply::json(200, json!({})),
    });
    let test = test(
        "test \"t\" {\n  on error {\n    type \"handled\"\n  }\n  if #send {\n    tap #gone\n    tap #never\n  }\n  tap #never\n}\n",
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Failed, "{told}");
    assert_eq!(acts(&fake), ["tap gone", "type handled"]);
    assert_eq!(steps(&report)[0], (r#"if #send › press "gone""#, Status::Failed));
}

#[test]
fn an_after_each_can_shoot_only_a_failed_test() {
    let fake = server(|body| match body.get("press").and_then(|node| node.as_str()) {
        Some("gone") => Reply::error(404, "no_node", "no node is \"gone\""),
        _ => Reply::json(200, json!({})),
    });
    let hook = "after each {\n  if test.status == \"failed\" {\n    type \"failed \" + test.name\n  } else {\n    type \"fine\"\n  }\n}\n";
    let (report, told) = played(&fake, &test(&format!("{hook}test \"t\" {{\n  tap #gone\n}}\n")));
    assert_eq!(report.status, Status::Failed, "{told}");
    assert_eq!(acts(&fake), ["tap gone", "type failed t"]);
    assert_eq!(
        steps(&report)[1].0,
        r#"after each › if test.status == "failed" › type "failed " + test.name → "failed t""#
    );

    let fake = self::fake();
    let (report, told) = played(&fake, &test(&format!("{hook}test \"t\" {{\n  tap #send\n}}\n")));
    assert_eq!(report.status, Status::Passed, "{told}");
    assert_eq!(acts(&fake), ["tap send", "type fine"]);
}

#[test]
fn the_debugger_stops_at_an_if_and_at_the_else_it_asks() {
    let fake = fake();
    let text = "test \"t\" {\n  if #banner {\n    tap #never\n  } else if #send {\n    tap #send\n  } else {\n    tap #never\n  }\n}\n";
    let (report, told) = debugged(&fake, text, &[2, 4, 6], "resume\nresume\nresume\n");
    assert_eq!(report.status, Status::Passed);
    // The else after the branch that played isn't asked.
    assert_eq!(stops(&told), [(2, "breakpoint"), (4, "breakpoint")]);
    assert_eq!(acts(&fake), ["tap send"]);
}
