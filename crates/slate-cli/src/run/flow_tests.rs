//! Calls and blocks as they play.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::*;
use crate::fake::{self, Fake, Reply};
use crate::report::Format;

pub(super) fn test(text: &str) -> Test {
    crate::lang::tests(Path::new("t.slate"), text, &mut crate::run::unexpanded)
        .unwrap_or_else(|problem| panic!("{problem}"))
        .remove(0)
}

pub(super) fn played(fake: &Fake, test: &Test) -> (TestReport, String) {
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
    let mut reporter = Reporter::new(Format::Verbose, Vec::new());
    let report = play(
        &Client::new(fake.port, "t"),
        test,
        out.path(),
        out.path(),
        &options,
        &mut reporter,
        &mut Around::alone(&mut || Span::Run),
    );
    (report, String::from_utf8(reporter.into_inner()).unwrap())
}

pub(super) fn steps(report: &TestReport) -> Vec<(&str, Status)> {
    report.steps.iter().map(|step| (step.step.as_str(), step.status)).collect()
}

/// What the test typed and tapped, in order.
pub(super) fn acts(fake: &Fake) -> Vec<String> {
    fake.requests()
        .iter()
        .filter(|request| request.line() == "POST /act")
        .map(|request| {
            let body = request.json();
            match (body.get("type"), body.get("press")) {
                (Some(text), _) => format!("type {}", text.as_str().unwrap()),
                (_, Some(node)) => format!("tap {}", node.as_str().unwrap_or("?")),
                _ => body.to_string(),
            }
        })
        .collect()
}

pub(super) fn server(act: impl Fn(&serde_json::Value) -> Reply + Send + Sync + 'static) -> Fake {
    Fake::start(move |request| match request.line().as_str() {
        "GET /info" => Reply::json(200, fake::info(&["press", "focus", "type", "until"])),
        "GET /tree" => Reply::json(200, fake::tree()),
        "POST /act" => act(&request.json()),
        "GET /shot" => Reply::error(501, "unsupported", "no render"),
        _ => Reply::json(200, json!({})),
    })
}

fn tapped(body: &serde_json::Value) -> Option<&str> {
    body.get("press").and_then(|node| node.as_str())
}

#[test]
fn functions_play_with_their_own_values_and_loops_go_over_lists_and_ranges() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test(
        r#"fn send(who, greeting = "hi") {
  type greeting + " " + who
}
test "t" {
  let who = "test's own"
  for name in ["ann", "bob"] {
    send(name)
  }
  for i in 3..2 {
    type "n" + i
  }
  send("cy", "yo")
  type who
}
"#,
    );
    assert!(test.records() && test.has_values() && test.has_flow());
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told}");
    assert_eq!(acts(&fake), ["type hi ann", "type hi bob", "type n3", "type n2", "type yo cy", "type test's own"]);
    let said: Vec<&str> = report.steps.iter().map(|step| step.step.as_str()).collect();
    assert_eq!(said[1], r#"for name = "ann" › send(name) › type greeting + " " + who → "hi ann""#);
    assert_eq!(said[3], r#"for i = 3 › type "n" + i → "n3""#);
    assert_eq!(said[5], r#"send("cy", "yo") › type greeting + " " + who → "yo cy""#);
    // Each step a step of its own, in the order it played.
    let indexes: Vec<usize> = report.steps.iter().map(|step| step.index).collect();
    assert_eq!(indexes, [1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn a_for_goes_over_the_nodes_a_selector_matches() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test("test \"t\" {\n  for row in \"Lunch?\", \"Invoice\" {\n    type row.label\n  }\n}\n");
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told}");
    assert_eq!(acts(&fake), ["type Lunch?", "type Invoice"]);
    let test = crate::lang::tests(
        Path::new("t.slate"),
        "test \"t\" {\n  let n = 2\n  for x in n {\n  }\n}\n",
        &mut crate::run::unexpanded,
    )
    .unwrap();
    let (report, _) = played(&fake, &test[0]);
    assert_eq!(report.status, Status::Error);
    assert_eq!(report.problem.unwrap().message, "a for goes over a list, not 2");
    assert_eq!(report.failed_step, Some(2));
}

#[test]
fn retry_precondition_and_on_error() {
    let flaky = Arc::new(AtomicUsize::new(0));
    let signed_in = Arc::new(AtomicUsize::new(0));
    let (counted, signing) = (flaky.clone(), signed_in.clone());
    let fake = server(move |body| match tapped(body) {
        Some("flaky") if counted.fetch_add(1, Ordering::SeqCst) < 2 => Reply::error(404, "no_node", "not yet"),
        Some("sign-in") => {
            signing.store(1, Ordering::SeqCst);
            Reply::json(200, json!({}))
        }
        Some("signed-in") if signing.load(Ordering::SeqCst) == 0 => Reply::error(404, "no_node", "signed out"),
        Some("gone") => Reply::error(404, "no_node", "no node is \"gone\""),
        _ => Reply::json(200, json!({})),
    });
    let test = test(
        r#"test "t" {
  retry 2 times {
    tap #flaky
  }
  precondition {
    check {
      tap #signed-in
    }
    setup {
      tap #sign-in
    }
  }
  precondition {
    check {
      type "fine"
    }
    setup {
      tap #never
    }
  }
  on error {
    type "cleanup"
  }
  tap #gone
  type "after"
}
"#,
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(
        acts(&fake),
        [
            "tap flaky",
            "tap flaky",
            "tap flaky",
            "tap signed-in",
            "tap sign-in",
            "tap signed-in",
            "type fine",
            "tap gone",
            "type cleanup"
        ]
    );
    assert_eq!(
        steps(&report),
        [
            (r#"try 1/3 › press "flaky""#, Status::Failed),
            (r#"try 2/3 › press "flaky""#, Status::Failed),
            (r#"try 3/3 › press "flaky""#, Status::Passed),
            (r#"precondition check › press "signed-in""#, Status::Failed),
            (r#"precondition setup › press "sign-in""#, Status::Passed),
            (r#"precondition check again › press "signed-in""#, Status::Passed),
            (r#"precondition check › type "fine""#, Status::Passed),
            (r#"press "gone""#, Status::Failed),
            (r#"on error › type "cleanup""#, Status::Passed),
            (r#"type "after""#, Status::Skipped),
        ]
    );
    // The failure stands, at its own step.
    assert_eq!(report.status, Status::Failed);
    assert_eq!(report.failed_step, Some(8));
    assert_eq!(report.problem.unwrap().message, "no node is \"gone\" (no_node)");
    assert_eq!(
        report.warnings,
        [
            "line 2: try 1 of 3 failed, so it tried again: not yet (no_node)",
            "line 2: try 2 of 3 failed, so it tried again: not yet (no_node)",
            "line 5: the precondition's check failed, so its setup ran: signed out (no_node)",
        ],
        "{told}"
    );
}

#[test]
fn retries_run_out_and_errors_are_not_retried() {
    let fake = server(|body| match tapped(body) {
        Some("never") => Reply::error(404, "no_node", "no"),
        _ => Reply::json(200, json!({})),
    });
    let (report, _) = played(&fake, &test("test \"t\" {\n  retry 1 time {\n    tap #never\n  }\n  type \"x\"\n}\n"));
    assert_eq!((report.status, report.failed_step), (Status::Failed, Some(2)));
    assert_eq!(steps(&report).last(), Some(&(r#"type "x""#, Status::Skipped)));
    // An app that's gone is an error: trying again won't help.
    let fake = Fake::start(|request| match request.line().as_str() {
        "GET /info" => Reply::json(200, fake::info(&["press"])),
        _ => Reply::error(500, "internal", "broken"),
    });
    let (report, _) = played(&fake, &test("test \"t\" {\n  retry 3 times {\n    tap #a\n  }\n}\n"));
    assert_eq!(report.status, Status::Error);
    assert_eq!(report.steps.len(), 1);
}

#[test]
fn a_handler_that_fails_too_is_a_warning() {
    let fake = server(|_| Reply::error(404, "no_node", "nothing"));
    let (report, _) = played(&fake, &test("test \"t\" {\n  on error {\n    tap #b\n  }\n  tap #a\n}\n"));
    assert_eq!(report.problem.unwrap().message, "nothing (no_node)");
    assert_eq!(report.failed_step, Some(1));
    assert_eq!(report.warnings, ["the on error block on line 2 failed too: nothing (no_node)"]);
}

#[test]
fn timeouts_cap_waits_and_fail_what_takes_longer() {
    let fake = server(|body| {
        if tapped(body) == Some("slow") {
            std::thread::sleep(Duration::from_millis(300));
        }
        Reply::json(200, json!({}))
    });
    let test = test(
        "test \"t\" {\n  wait for #ready within 5s timeout 1s\n  timeout 200ms {\n    tap #slow\n    type \"late\"\n  }\n}\n",
    );
    let (report, told) = played(&fake, &test);
    let wait = fake.requests().into_iter().find(|request| request.line() == "POST /wait");
    let waited = wait.unwrap_or_else(|| panic!("{:?}", fake.lines())).json()["timeout"].as_u64().unwrap();
    assert!((900..=1000).contains(&waited), "the wait is capped to the line's timeout: {waited}");
    assert_eq!(report.status, Status::Failed, "{told}");
    assert_eq!(report.failed_step, Some(2));
    assert_eq!(report.problem.unwrap().message, "took longer than the 0.2s timeout on line 3");
    assert!(!acts(&fake).contains(&"type late".to_owned()));
}

#[test]
fn a_launched_app_without_a_server_cannot_play_calls_and_blocks() {
    let test = test("test \"t\" {\n  retry 1 time {\n    tap #a\n  }\n}\n");
    assert!(test.records() && test.has_flow() && !test.has_values());
}

/// Plays the first test of `text` with breakpoints on `lines` and `commands`
/// on stdin; gives the report and what was told as ndjson.
pub(super) fn debugged(
    fake: &Fake,
    text: &str,
    lines: &[usize],
    commands: &str,
) -> (TestReport, Vec<serde_json::Value>) {
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("t.slate");
    std::fs::write(&file, text).unwrap();
    let test = crate::lang::tests(&file, text, &mut crate::run::unexpanded)
        .unwrap_or_else(|problem| panic!("{problem}"))
        .remove(0);
    let breakpoints: Vec<Breakpoint> = lines.iter().map(|&line| Breakpoint { file: file.clone(), line }).collect();
    let input = Box::new(std::io::Cursor::new(commands.to_owned()));
    let options = Options {
        shots: Shots::Never,
        record: false,
        encoding: Encoding::Gif,
        ffmpeg: None,
        update_baselines: false,
        debug: Some(Debugger::new(&breakpoints, input).unwrap()),
        walk: None,
        seed: 0,
        secrets: Vec::new(),
        settle: None,
    };
    let mut reporter = Reporter::new(Format::Ndjson, Vec::new());
    let report = play(
        &Client::new(fake.port, "t"),
        &test,
        out.path(),
        out.path(),
        &options,
        &mut reporter,
        &mut Around::alone(&mut || Span::Run),
    );
    let told = String::from_utf8(reporter.into_inner()).unwrap();
    (report, told.lines().map(|line| serde_json::from_str(line).unwrap()).collect())
}

/// The line and reason of each stop.
pub(super) fn stops(told: &[serde_json::Value]) -> Vec<(u64, &str)> {
    told.iter()
        .filter(|event| event["event"] == "paused")
        .map(|event| (event["line"].as_u64().unwrap(), event["reason"].as_str().unwrap()))
        .collect()
}

const DEBUGGED: &str = r##"screen inbox = #inbox {
  lunch = "Lunch?"
}
fn greet(who) {
  type "hi " + who
}
test "t" {
  greet("ann")
  tap inbox.lunch
  type "bye" into inbox.lunch
  type "end"
}
"##;

#[test]
fn a_breakpoint_pauses_before_its_line_and_step_goes_into_functions() {
    let fake = server(|_| Reply::json(200, json!({})));
    let (report, told) = debugged(&fake, DEBUGGED, &[8, 10], "step\nhop\nresume\nstep\nresume\n");
    assert_eq!(report.status, Status::Passed, "{told:?}");
    // `type ... into` is two steps and one stop.
    assert_eq!(stops(&told), [(8, "breakpoint"), (5, "step"), (10, "breakpoint"), (11, "step")]);
    let inside = told.iter().find(|event| event["event"] == "paused" && event["line"] == 5).unwrap();
    assert_eq!(inside["resolved"][0]["name"], "greet");
    assert_eq!(inside["resolved"][0]["kind"], "function");
    assert_eq!(inside["resolved"][0]["line"], 4);
    let problem = told.iter().find(|event| event["event"] == "error").unwrap();
    assert!(problem["message"].as_str().unwrap().contains("hop"));
}

#[test]
fn stop_plays_nothing_more_and_fails_nothing() {
    let fake = server(|_| Reply::json(200, json!({})));
    let (report, told) = debugged(&fake, DEBUGGED, &[9], "stop\n");
    assert_eq!(report.status, Status::Skipped, "{told:?}");
    assert_eq!(report.warnings, ["stopped by the debugger"]);
    assert_eq!(acts(&fake), ["type hi ann"]);
    let statuses: Vec<Status> = report.steps.iter().map(|step| step.status).collect();
    assert_eq!(statuses[0], Status::Passed);
    assert!(statuses[1..].iter().all(|status| *status == Status::Skipped), "{statuses:?}");

    // A retry or an on error block doesn't carry on after it.
    let text = "test \"t\" {\n  on error {\n    type \"no\"\n  }\n  retry 3 times {\n    type \"a\"\n  }\n}\n";
    let fake = server(|_| Reply::json(200, json!({})));
    let (report, _) = debugged(&fake, text, &[6], "");
    assert_eq!(report.status, Status::Skipped);
    assert!(acts(&fake).is_empty());
}

#[test]
fn a_step_says_what_its_names_stood_for() {
    let fake = server(|_| Reply::json(200, json!({})));
    let (report, _) = debugged(&fake, DEBUGGED, &[], "");
    let resolved = |step: usize| -> Vec<(&str, usize)> {
        report.steps[step].resolved.iter().map(|name| (name.name.as_str(), name.line)).collect()
    };
    assert_eq!(resolved(0), [("greet", 4)]);
    assert_eq!(resolved(1), [("inbox.lunch", 2)]);
    assert!(report.steps[1].resolved[0].selector.as_deref().unwrap().contains("Lunch?"));
    assert!(resolved(4).is_empty());
}

/// A project with a global file and a helpers file its test imports: the
/// test file's path, and where helpers.slate is.
fn project(dir: &Path) -> (PathBuf, PathBuf) {
    std::fs::write(dir.join("slate.toml"), "").unwrap();
    std::fs::write(dir.join("global.slate"), "alias done = #done\n").unwrap();
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    let helpers = dir.join("lib/helpers.slate");
    std::fs::write(&helpers, "screen inbox = #inbox {\n  lunch = \"Lunch?\"\n}\n\nfn greet(who) {\n  type \"hi \" + who\n  tap inbox.lunch\n}\n").unwrap();
    let test = dir.join("tests/t.slate");
    std::fs::write(&test, "import \"../lib/helpers.slate\"\n\ntest \"t\" {\n  greet(\"ann\")\n  tap done\n}\n")
        .unwrap();
    (test, helpers)
}

#[test]
fn an_imported_function_s_steps_are_on_its_own_file_s_lines() {
    let dir = tempfile::tempdir().unwrap();
    let (path, helpers) = project(dir.path());
    let helpers_name = helpers.display().to_string();
    let test = read(&path).unwrap().remove(0);
    assert!(test.plays(&Breakpoint { file: helpers.clone(), line: 6 }));
    assert!(!test.plays(&Breakpoint { file: path.clone(), line: 6 }));

    let fake = server(|body| match tapped(body) {
        Some("done") => Reply::json(404, json!({"error": "no node matches"})),
        _ => Reply::json(200, json!({})),
    });
    let (report, said) = played(&fake, &test);
    let at: Vec<(Option<&str>, Option<usize>)> =
        report.steps.iter().map(|step| (step.file.as_deref(), step.line)).collect();
    assert_eq!(at, [(Some(helpers_name.as_str()), Some(6)), (Some(helpers_name.as_str()), Some(7)), (None, Some(5))]);
    assert!(said.contains(&format!("line 6 of {helpers_name}")), "{said}");
    // The field is the helpers file's, the alias the global file's.
    let lunch = &report.steps[1].resolved;
    assert_eq!((lunch[0].name.as_str(), lunch[0].file.as_deref()), ("greet", Some(helpers_name.as_str())));
    assert_eq!(
        (lunch[1].name.as_str(), lunch[1].line, lunch[1].file.as_deref()),
        ("inbox.lunch", 2, Some(helpers_name.as_str()))
    );
    let done = &report.steps[2].resolved[0];
    assert!(done.file.as_deref().is_some_and(|file| file.ends_with("global.slate")), "{done:?}");
    assert!(said.contains(&format!("inbox.lunch → field (line 2 of {helpers_name})")), "{said}");
}

#[test]
fn a_breakpoint_in_an_imported_file_pauses_there() {
    let dir = tempfile::tempdir().unwrap();
    let (path, helpers) = project(dir.path());
    let test = read(&path).unwrap().remove(0);
    let fake = server(|_| Reply::json(200, json!({})));
    let out = tempfile::tempdir().unwrap();
    let options = Options {
        shots: Shots::Never,
        record: false,
        encoding: Encoding::Gif,
        ffmpeg: None,
        update_baselines: false,
        debug: Some(
            Debugger::new(&[Breakpoint { file: helpers.clone(), line: 7 }], Box::new(std::io::Cursor::new("resume\n")))
                .unwrap(),
        ),
        walk: None,
        seed: 0,
        secrets: Vec::new(),
        settle: None,
    };
    let mut reporter = Reporter::new(Format::Ndjson, Vec::new());
    let report = play(
        &Client::new(fake.port, "t"),
        &test,
        out.path(),
        out.path(),
        &options,
        &mut reporter,
        &mut Around::alone(&mut || Span::Run),
    );
    assert_eq!(report.status, Status::Passed);
    let told = String::from_utf8(reporter.into_inner()).unwrap();
    let paused: Vec<serde_json::Value> = told
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|event| event["event"] == "paused")
        .collect();
    assert_eq!(paused.len(), 1, "{told}");
    assert_eq!(
        (paused[0]["file"].as_str(), paused[0]["line"].as_u64()),
        (Some(helpers.display().to_string().as_str()), Some(7))
    );
}

#[test]
fn a_function_returns_its_value_to_a_let_an_argument_and_a_return() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test(
        r#"fn twice(n) {
  return n * 2
}
fn quad(n) {
  return twice(twice(n))
}
fn first_over(low) {
  for i in 1..9 {
    type "saw " + i
    return i + low
  }
  type "never"
}
fn stop_early() {
  type "once"
  return
  type "never"
}
test "t" {
  let a = quad(3)
  let b = twice(twice(a))
  type a + b
  let c = first_over(10)
  stop_early()
  type c
}
"#,
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told}");
    assert_eq!(acts(&fake), ["type 60", "type saw 1", "type once", "type 11"]);
}

#[test]
fn a_function_that_returned_nothing_gives_a_let_no_value() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test(
        "fn maybe(n) {\n  for i in [] {\n    return i\n  }\n}\ntest \"t\" {\n  let x = maybe(0)\n  type \"never\"\n}\n",
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Error, "{told}");
    assert!(told.contains("maybe returned nothing"), "{told}");
    assert!(acts(&fake).is_empty());
}

#[test]
fn a_return_in_a_branch_ends_the_function() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test(
        "fn pick(n) {\n  if n > 1 {\n    return \"big\"\n  } else {\n    return \"small\"\n  }\n  type \"never\"\n}\ntest \"t\" {\n  let a = pick(5)\n  let b = pick(0)\n  type a + b\n}\n",
    );
    let (report, told) = played(&fake, &test);
    assert_eq!(report.status, Status::Passed, "{told}");
    assert_eq!(acts(&fake), ["type bigsmall"]);
}

#[test]
fn log_shows_in_the_report_and_save_writes_a_listed_file() {
    let fake = server(|_| Reply::json(200, json!({})));
    let test = test("test \"t\" {\n  let u = {name: \"ann\", n: 2}\n  log u.name\n  save [u] to \"my users.csv\"\n}\n");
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
    let mut reporter = Reporter::new(Format::Verbose, Vec::new());
    let report = play(
        &Client::new(fake.port, "t"),
        &test,
        out.path(),
        out.path(),
        &options,
        &mut reporter,
        &mut Around::alone(&mut || Span::Run),
    );
    assert_eq!(report.status, Status::Passed, "{report:?}");
    let said = String::from_utf8(reporter.into_inner()).unwrap();
    assert!(said.contains("log u.name → \"ann\""), "{said}");
    assert_eq!(std::fs::read_to_string(out.path().join("my users.csv")).unwrap(), "name,n\nann,2\n");
    let saved: Vec<_> = report.steps.iter().flat_map(|step| step.saved.iter()).collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert!(saved[0].path.ends_with("my users.csv"), "{saved:?}");
    assert!(matches!(saved[0].kind, SavedKind::Data));
}

#[test]
fn check_accessibility_fails_on_what_it_finds_and_its_skip_file_is_beside_the_test() {
    let fake = Fake::start(|request| match request.line().as_str() {
        "GET /info" => Reply::json(200, fake::info(&["press", "focus"])),
        "GET /tree" => Reply::json(
            200,
            json!({"rev": 1, "window": {"width": 400.0, "height": 300.0, "scale": 2.0},
                "nodes": [{"ref": 1, "role": "Window", "enabled": true, "focused": false,
                "frame": {"x": 0.0, "y": 0.0, "width": 400.0, "height": 300.0},
                "children": [{"ref": 2, "role": "Button", "id": "close", "enabled": true, "focused": false,
                    "frame": {"x": 0.0, "y": 0.0, "width": 40.0, "height": 40.0}, "actions": ["press"]}]}]}),
        ),
        _ => Reply::error(501, "unsupported", "not here"),
    });
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a11y.skip"), "label: #close\n").unwrap();
    let test = |text: &str| {
        crate::lang::tests(&dir.path().join("t.slate"), text, &mut crate::run::unexpanded)
            .unwrap_or_else(|problem| panic!("{problem}"))
            .remove(0)
    };

    let (report, _) = played(&fake, &test("test \"t\" {\n  check accessibility\n}\n"));
    assert_eq!(steps(&report), [("check accessibility", Status::Failed)], "{:?}", report.steps[0].problem);
    let message = &report.steps[0].problem.as_ref().unwrap().message;
    assert!(message.contains("no label: Button #close"), "{message}");
    assert!(message.contains("tab and order weren't checked"), "{message}");

    let (report, _) = played(&fake, &test("test \"t\" {\n  check accessibility skip \"a11y.skip\"\n}\n"));
    assert_eq!(report.steps[0].status, Status::Passed, "{:?}", report.steps[0].problem);
}
