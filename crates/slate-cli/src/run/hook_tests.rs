//! Before and after blocks as they play around tests.

use std::path::Path;

use serde_json::json;

use super::flow_tests::{acts, played, server, steps, test};
use super::*;
use crate::fake::{Fake, Reply};
use crate::report::Format;

/// A server that has no node `gone` and a node of every other name.
fn fake() -> Fake {
    server(|body| match body.get("press").and_then(|node| node.as_str()) {
        Some("gone") => Reply::error(404, "no_node", "no node is \"gone\""),
        _ => Reply::json(200, json!({})),
    })
}

/// Plays `tests` on one app, in order, and says what each test ended as.
fn played_all(fake: &Fake, tests: &[Test]) -> Vec<TestReport> {
    let workers = [Worker::Server { client: Client::new(fake.port, "t"), wait: 0 }];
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
    };
    let reporter = |output| Reporter::new(Format::Json, output);
    play_all(&workers, tests, out.path(), &options, &reporter, || Output::Held(Vec::new()))
}

#[test]
fn each_blocks_wrap_the_test_and_the_after_one_sees_how_it_ended() {
    let fake = fake();
    let test = test(
        r#"before each {
  type "before " + test.name + " in " + test.file
}
after each {
  type "after " + test.name + " " + test.status
}
test "t" {
  tap #gone
  type "never"
}
"#,
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Failed, "{told}");
    assert_eq!(acts(&fake), ["type before t in t.slate", "tap gone", "type after t failed"]);
    let said = steps(&report);
    assert_eq!(
        said[0],
        (r#"before each › type "before " + test.name + " in " + test.file → "before t in t.slate""#, Status::Passed)
    );
    assert_eq!(said[1].1, Status::Failed);
    assert_eq!(said[2], (r#"type "never""#, Status::Skipped));
    assert_eq!(said[3].0, r#"after each › type "after " + test.name + " " + test.status → "after t failed""#);
    assert_eq!(report.failed_step, Some(2));
}

#[test]
fn a_failed_before_each_skips_the_test_and_the_after_each_still_plays() {
    let fake = fake();
    let test =
        test("before each {\n  tap #gone\n}\nafter each {\n  type test.status\n}\ntest \"t\" {\n  type \"never\"\n}\n");
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Failed, "{told}");
    assert_eq!(acts(&fake), ["tap gone", "type failed"]);
    assert_eq!(steps(&report)[1], (r#"type "never""#, Status::Skipped));
}

#[test]
fn an_after_each_that_fails_fails_a_test_that_passed_and_warns_after_one_that_failed() {
    let fake = fake();
    let text = |line: &str| format!("after each {{\n  tap #gone\n}}\ntest \"t\" {{\n  {line}\n}}\n");
    let (report, _) = played(&fake, &test(&text("type \"hi\"")));
    assert_eq!(report.status, Status::Failed);
    assert_eq!(report.failed_step, Some(2));
    let (report, _) = played(&fake, &test(&text("tap #gone")));
    assert_eq!(report.status, Status::Failed);
    assert_eq!(report.failed_step, Some(1));
    assert!(report.warnings[0].starts_with("the after each block (line 1) failed too: "), "{:?}", report.warnings);
}

/// A project with a global file and two test files, `a` and `b`, each with
/// all blocks; `a`'s before all does `first`, its first test `a1`.
fn project(dir: &Path, first: &str, a1: &str) -> Vec<Test> {
    std::fs::write(dir.join("slate.toml"), "").unwrap();
    std::fs::write(
        dir.join(crate::lang::GLOBAL_FILE),
        "before all {\n  type \"global before\"\n}\nafter all {\n  type \"global after\"\n}\n",
    )
    .unwrap();
    let all = |before: &str, name: &str| {
        format!("before all {{\n  {before}\n}}\nafter all {{\n  type \"{name} after\"\n}}\n")
    };
    let mut tests = Vec::new();
    for (name, text) in [
        ("a", format!("{}test \"a1\" {{\n  {a1}\n}}\ntest \"a2\" {{\n  type \"a2\"\n}}\n", all(first, "a"))),
        ("b", format!("{}test \"b1\" {{\n  type \"b1\"\n}}\n", all("type \"b before\"", "b"))),
    ] {
        let path = dir.join(format!("{name}.slate"));
        std::fs::write(&path, &text).unwrap();
        tests.extend(crate::lang::tests(&path, &text, &mut unexpanded).unwrap());
    }
    tests
}

#[test]
fn all_blocks_play_once_around_their_file_s_tests_and_the_global_file_s_around_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    let reports = played_all(&fake, &project(dir.path(), "type \"a before\"", "type \"a1\""));
    assert!(reports.iter().all(|report| report.status == Status::Passed), "{reports:?}");
    assert_eq!(
        acts(&fake),
        [
            "type global before",
            "type a before",
            "type a1",
            "type a2",
            "type a after",
            "type b before",
            "type b1",
            "type b after",
            "type global after",
        ]
    );
    let said: Vec<&str> = reports[0].steps.iter().map(|step| step.step.as_str()).collect();
    assert_eq!(said[..2], [r#"before all › type "global before""#, r#"before all › type "a before""#]);
    let said: Vec<&str> = reports[2].steps.iter().map(|step| step.step.as_str()).collect();
    assert_eq!(said[said.len() - 2..], [r#"after all › type "b after""#, r#"after all › type "global after""#]);
}

#[test]
fn a_failed_before_all_fails_its_file_s_tests_on_that_app_and_its_after_all_still_plays() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    let reports = played_all(&fake, &project(dir.path(), "tap #gone", "type \"a1\""));
    assert_eq!(
        acts(&fake),
        [
            "type global before",
            "tap gone",
            "type a after",
            "type b before",
            "type b1",
            "type b after",
            "type global after"
        ]
    );
    assert_eq!(reports[0].status, Status::Failed);
    assert_eq!(reports[1].status, Status::Failed);
    let problem = reports[1].problem.as_ref().unwrap();
    assert!(
        problem.message.starts_with("not played: the before all block (line 1) failed in \"a1\": "),
        "{}",
        problem.message
    );
    let skipped: Vec<_> = reports[1].steps.iter().map(|step| (step.step.as_str(), step.status)).collect();
    assert_eq!(skipped[0], (r#"type "a2""#, Status::Skipped));
    assert_eq!(reports[2].status, Status::Passed);
}

#[test]
fn a_test_the_app_can_t_play_still_has_its_file_s_all_blocks_played_around_it() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    let reports = played_all(&fake, &project(dir.path(), "type \"a before\"", "scroll #rows down 1"));
    assert_eq!(reports[0].status, Status::Error, "{:?}", reports[0]);
    assert_eq!(reports[0].failed_step, Some(1));
    assert_eq!(reports[1].status, Status::Passed);
    assert_eq!(
        acts(&fake),
        [
            "type global before",
            "type a before",
            "type a2",
            "type a after",
            "type b before",
            "type b1",
            "type b after",
            "type global after",
        ]
    );
}
