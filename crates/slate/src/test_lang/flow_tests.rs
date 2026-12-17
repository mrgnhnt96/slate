//! Functions, screens, aliases and blocks.

use super::*;
use crate::steps::Step;
use crate::tree::Target;

fn file(text: &str) -> File {
    parse(text).unwrap_or_else(|errors| panic!("{}", errors[0].pointed()))
}

fn errors(text: &str) -> Vec<Error> {
    parse(text).expect_err("it should not read")
}

fn first_error(text: &str) -> Error {
    errors(text).remove(0)
}

/// The one test's lines, of a file with these definitions and test lines.
fn test_lines(defs: &str, lines: &str) -> Vec<Line> {
    let mut file = file(&format!("{defs}\ntest \"t\" {{\n{lines}\n}}\n"));
    file.tests.remove(0).lines
}

fn target(defs: &str, line: &str) -> Target {
    match &test_lines(defs, line)[..] {
        [Line { action: Action::Step(Step::Press(target)), .. }] => target.clone(),
        other => panic!("{other:?}"),
    }
}

fn select(text: &str) -> Target {
    Target::Select(crate::select::Selector::parse(text).unwrap())
}

fn block(line: &Line) -> &Block {
    match &line.action {
        Action::Block(block) => block,
        other => panic!("not a block: {other:?}"),
    }
}

const SCREENS: &str = r#"
alias send, go = button "Send"
alias list = #mail-list
screen inbox, mail = #inbox {
  compose = button "Compose"
  rows = row in list
  toolbar = #toolbar {
    archive = button "Archive"
    last_row = row last
  }
}
"#;

#[test]
fn screens_and_aliases_name_selectors() {
    // An alias that's a plain target stays one.
    assert_eq!(
        target(SCREENS, "  tap send"),
        Target::Match(crate::tree::Query { id: None, role: Some("button".into()), label: Some("Send".into()) })
    );
    assert_eq!(target(SCREENS, "  tap go"), target(SCREENS, "  tap send"));
    assert_eq!(target(SCREENS, "  tap list"), Target::Id("mail-list".into()));
    assert_eq!(target(SCREENS, "  tap inbox"), Target::Id("inbox".into()));
    // Fields are found inside their screen, by either of its names.
    assert_eq!(target(SCREENS, "  tap inbox.compose"), select("button \"Compose\" in #inbox"));
    assert_eq!(target(SCREENS, "  tap mail.compose"), select("button \"Compose\" in #inbox"));
    assert_eq!(target(SCREENS, "  tap inbox.rows"), select("row in *:is(#mail-list) in #inbox"));
    assert_eq!(target(SCREENS, "  tap mail.toolbar.archive"), select("button \"Archive\" in #toolbar in #inbox"));
    assert_eq!(target(SCREENS, "  tap inbox.toolbar.last_row"), select("row in #toolbar in #inbox last"));
    // A name goes where a role goes, in any selector.
    assert_eq!(target(SCREENS, "  tap row in list first"), select("row in *:is(#mail-list) first"));
    assert_eq!(target(SCREENS, "  tap inbox.rows nth 2"), select("*:is(row in *:is(#mail-list) in #inbox) nth 2"));
    // Not an id's, a label's or a property's.
    assert_eq!(target(SCREENS, "  tap #list"), Target::Id("list".into()));
    assert_eq!(target(SCREENS, "  tap \"list\""), target("", "  tap \"list\""));
    // In a value's read, and the line goes on after it.
    let lines = test_lines(SCREENS, "  expect count(inbox.rows) > 2\n  wait for inbox.compose within 2s");
    assert_eq!(lines.len(), 2);
    let Action::Step(Step::Until(until)) = &lines[1].action else { panic!("{:?}", lines[1]) };
    assert_eq!((until.node.clone(), until.timeout), (select("button \"Compose\" in #inbox"), 2000));
}

#[test]
fn screen_problems() {
    let error = first_error(&format!("{SCREENS}test \"t\" {{\n  tap inbox.nope\n}}\n"));
    assert_eq!((error.line, error.column), (13, 13));
    assert_eq!(error.message, "inbox has no field `nope` (its fields: compose, rows, toolbar)");
    let error = first_error("screen a = #a {\n  b = #b\n  b = #c\n}\n");
    assert_eq!((error.line, error.message.as_str()), (3, "a already has a field `b`, on line 2"));
    let error = first_error("screen a = #a {\n  b #b\n}\n");
    assert!(error.message.starts_with("expected `=`"), "{}", error.message);
    let error = first_error("alias a = #a {\n");
    assert!(error.message.starts_with("expected the end of the line"), "{}", error.message);
    // The screen's lines aren't read as more problems.
    assert_eq!(errors("screen a = #a {\n  b = #b {\n    c = [\n  }\n}\ntest \"t\" {\n}\n").len(), 1);
}

#[test]
fn a_name_means_one_thing() {
    let error = first_error("alias a = #a\nscreen b, a = #b\n");
    assert_eq!((error.line, error.column), (2, 11));
    assert_eq!(error.message, "`a` is already an alias on line 1: a name means one thing");
    let error = first_error("screen open = #open\nfn open() {\n}\n");
    assert_eq!(
        (error.line, error.message.as_str()),
        (2, "`open` is already a screen on line 1: a name means one thing")
    );
    let error = first_error("fn go() {\n}\nfn go(a) {\n}\n");
    assert_eq!(
        (error.line, error.message.as_str()),
        (3, "`go` is already a function on line 1: a name means one thing")
    );
    let error = first_error("alias click = #a\n");
    assert_eq!(error.message, "`click` is one of the language's own words; call the alias something else");
    let error = first_error("alias inbox = #a\ntest \"t\" {\n  let inbox = 2\n}\n");
    assert_eq!((error.line, error.column), (3, 7));
    assert_eq!(error.message, "`inbox` is an alias (line 1); call the variable something else");
    let error = first_error("alias x = #a\nfn go(x) {\n}\n");
    assert_eq!(error.message, "parameter `x` is an alias (line 1); call it something else");
    let error = first_error("alias x = #a\ntest \"t\" {\n  for x in [1] {\n  }\n}\n");
    assert_eq!(error.message, "`x` is an alias (line 1); call the variable something else");
}

#[test]
fn functions_take_arguments_and_defaults() {
    let file = file(
        "test \"t\" {\n  send_to(\"ann\")\n  send_to(\"bob\", \"Hi\" + \"!\")\n}\n\
         fn send_to(who, subject = \"Hello\") {\n  type who into #to\n  let shown = subject\n}\n",
    );
    let [function] = &file.functions[..] else { panic!("{:?}", file.functions) };
    assert_eq!((function.name.as_str(), function.line), ("send_to", 5));
    let params: Vec<(&str, bool)> =
        function.params.iter().map(|param| (param.name.as_str(), param.default.is_some())).collect();
    assert_eq!(params, [("who", false), ("subject", true)]);
    assert_eq!(function.params[1].default, Some(Expr::Text("Hello".into())));
    assert_eq!(function.lines.len(), 3, "{:?}", function.lines);
    let calls: Vec<&Call> = file.tests[0]
        .lines
        .iter()
        .map(|line| match &line.action {
            Action::Call(call) => call,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        (calls[0].name.as_str(), calls[0].args.len(), calls[0].code.as_str()),
        ("send_to", 1, "send_to(\"ann\")")
    );
    assert_eq!(calls[1].args.len(), 2);
}

#[test]
fn function_problems() {
    let defs = "fn go(a, b = 1) {\n}\n";
    let call = |line: &str| first_error(&format!("{defs}test \"t\" {{\n  {line}\n}}\n"));
    assert_eq!(call("go()").message, "go takes 1 to 2 arguments (a, b), not 0");
    assert_eq!(call("go(1, 2, 3)").message, "go takes 1 to 2 arguments (a, b), not 3");
    assert_eq!(call("gone(1)").message, "`gone` isn't a function (there are: go)");
    assert!(call("go(1").message.starts_with("expected `,`"), "{}", call("go(1").message);
    assert!(call("go(nope)").message.starts_with("`nope` isn't a variable here"));
    assert!(first_error("fn go(a = 1, b) {\n}\n").message.contains("without a default can't come after"));
    assert_eq!(first_error("fn go(a, a) {\n}\n").message, "go already has a parameter `a`");
    assert!(first_error("fn go(it) {\n}\n").message.contains("the language's own"));
    assert!(first_error("fn go {\n}\n").message.starts_with("expected `(` straight after"));
    // Parameters are the function's variables, and a test's aren't.
    assert!(first_error("fn go() {\n  type a\n}\n").message.starts_with("`a` isn't a variable here"));
    // No recursion, direct or not.
    let error = first_error("fn a() {\n  a()\n}\n");
    assert_eq!((error.line, error.message.as_str()), (2, "a calls itself: a function can't"));
    let errors = errors("fn a() {\n  retry 1 time {\n    b()\n  }\n}\nfn b() {\n  c()\n}\nfn c() {\n  a()\n}\n");
    let said: Vec<(usize, &str)> = errors.iter().map(|error| (error.line, error.message.as_str())).collect();
    assert_eq!(
        said,
        [
            (3, "a calls itself (a → b → c → a): a function can't"),
            (7, "b calls itself (b → c → a → b): a function can't"),
            (10, "c calls itself (c → a → b → c): a function can't"),
        ]
    );
}

#[test]
fn blocks_hold_lines() {
    let lines = test_lines(
        "",
        r#"  for name in ["a", "b"] {
    type name
  }
  for i in 1..3 {
    click #next
  }
  for row in row in #list {
    let label = row.label
  }
  for n in find row in #list {
  }
  retry 2 times {
    click #refresh
    expect #fresh
  }
  retry 1 time {
  }
  timeout 1.5s {
    wait for #synced
  }
  click #save timeout 2s
  type "a timeout 2s"
  precondition {
    check {
      expect #signed-in
    }
    setup {
      click #sign-in
    }
  }
  on error {
    shot "failed"
  }"#,
    );
    let flows: Vec<&Flow> =
        lines.iter().filter(|line| matches!(line.action, Action::Block(_))).map(|line| &block(line).flow).collect();
    assert_eq!(flows.len(), 10);
    assert_eq!(
        *flows[0],
        Flow::For {
            var: "name".into(),
            over: Over::Value(Expr::List(vec![Expr::Text("a".into()), Expr::Text("b".into())]))
        }
    );
    assert_eq!(*flows[1], Flow::For { var: "i".into(), over: Over::Range(Expr::Number(1.), Expr::Number(3.)) });
    assert_eq!(
        *flows[2],
        Flow::For { var: "row".into(), over: Over::Value(Expr::Find { node: select("row in #list"), fields: None }) }
    );
    assert_eq!(block(&lines[2]).lines.len(), 1);
    assert!(matches!(flows[3], Flow::For { .. }));
    assert_eq!((flows[4], block(&lines[4]).code.as_str()), (&Flow::Retry(2), "retry 2 times"));
    assert_eq!(block(&lines[4]).lines.len(), 2);
    assert_eq!(*flows[5], Flow::Retry(1));
    assert_eq!(*flows[6], Flow::Timeout(1500));
    // A line's own timeout is a block of the line.
    let save = block(&lines[7]);
    assert_eq!((&save.flow, save.code.as_str()), (&Flow::Timeout(2000), "click #save timeout 2s"));
    assert_eq!(save.lines.len(), 1);
    assert_eq!(save.lines[0].action, test_lines("", "  click #save").remove(0).action);
    // Quoted text that ends that way is the text.
    assert!(matches!(lines[8].action, Action::Step(_) | Action::Value(_)), "{:?}", lines[8]);
    let precondition = block(&lines[9]);
    assert_eq!(precondition.flow, Flow::Precondition);
    let parts: Vec<&Flow> = precondition.lines.iter().map(|line| &block(line).flow).collect();
    assert_eq!(parts, [&Flow::Check, &Flow::Setup]);
    assert_eq!(block(&lines[10]).flow, Flow::OnError);
}

#[test]
fn block_problems() {
    let error = |lines: &str| first_error(&format!("test \"t\" {{\n{lines}\n}}\n"));
    assert_eq!(error("  retry 0 times {\n  }").message, "retry 1 time or more");
    assert!(error("  retry 2 {\n  }").message.starts_with("expected `times`"));
    assert!(error("  timeout 5 {\n  }").message.contains("needs its unit"));
    assert!(error("  for x [1] {\n  }").message.starts_with("expected `in`"));
    assert!(error("  for it in [1] {\n  }").message.contains("the language's own"));
    assert_eq!(
        error("  click #a {\n  }").message,
        "only if, for, retry, timeout, on error, precondition and in window open a block here"
    );
    assert_eq!(error("  check {\n  }").message, "a check block goes in a precondition block");
    assert_eq!(error("  on error {\n    on error {\n    }\n  }").message, "an on error block can't go in another");
    let two = error("  on error {\n  }\n  on error {\n  }");
    assert_eq!((two.line, two.message.as_str()), (4, "this test already has an on error block, on line 2"));
    let error_at = |lines: &str| {
        let error = error(lines);
        (error.line, error.message)
    };
    assert_eq!(
        error_at("  precondition {\n    setup {\n    }\n  }"),
        (2, "a precondition holds a check { block, then a setup { block, one of each".into())
    );
    assert_eq!(
        error_at("  precondition {\n    click #a\n  }").1,
        "a precondition holds a check { block, then a setup { block"
    );
    assert!(error("  click #a timeout 2").message.contains("needs its unit"));
    // A block's variable is known in it.
    assert!(error("  for x in [1] {\n  }\n  type y").message.starts_with("`y` isn't a variable here"));
    // A block left open is found at the next test.
    let open = first_error("test \"a\" {\n  retry 1 time {\n    click #a\n}\ntest \"b\" {\n}\n");
    assert_eq!((open.line, open.message.as_str()), (5, "this test (line 1) has no closing } before this"));
    // Names a block's lines save are the test's.
    assert_eq!(error("  shot \"a\"\n  retry 1 time {\n    shot \"a\"\n  }").line, 4);
}

#[test]
fn the_readme_example_reads() {
    let file = file(README);
    assert_eq!((file.tests.len(), file.functions.len()), (1, 1));
}

/// The example in the README's "Functions, screens and blocks".
const README: &str = r#"alias send = button "Send"
screen inbox, mail = #inbox {
  compose = button "Compose"
  rows = row in #mail-list
  toolbar = #toolbar {
    archive = button "Archive"
  }
}

fn write_to(who, subject = "Hi") {
  tap inbox.compose
  type who into #to
  type subject into #subject
  tap send
}

test "sending" {
  write_to("ann@example.com")
  for who in ["bob@example.com", "cy@example.com"] {
    write_to(who, "Lunch?")
  }
  for row in inbox.rows {
    expect row.label != ""
  }
  tap mail.toolbar.archive timeout 2s
}
"#;

const GIVES: &str = "fn two() {\n  return 2\n}\nfn none() {\n  return\n}\nfn add(a, b = 1) {\n  return a + b\n}\n";

#[test]
fn a_function_returns_a_value_to_a_let() {
    let lines = test_lines(GIVES, "  let x = add(1)");
    let [Line { action: Action::Call(call), .. }] = &lines[..] else { panic!("{lines:?}") };
    assert_eq!((call.name.as_str(), call.bind.as_deref()), ("add", Some("x")));
    let lines = test_lines(GIVES, "  let x = two()\n  assume x == 2");
    assert_eq!(lines.len(), 2);
}

#[test]
fn a_call_is_an_argument_or_a_return() {
    let lines = test_lines(GIVES, "  let x = add(two(), add(1, 2))");
    // Each inner call first, its result in a hidden variable; then the call.
    let names: Vec<(&str, Option<&str>)> = lines
        .iter()
        .map(|line| match &line.action {
            Action::Call(call) => (call.name.as_str(), call.bind.as_deref()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(names, [("two", Some("$call1")), ("add", Some("$call2")), ("add", Some("x"))]);
    let file = file(&format!("{GIVES}fn wrap() {{\n  return add(1)\n}}\n"));
    let wrap = file.functions.iter().find(|function| function.name == "wrap").unwrap();
    assert!(matches!(
        &wrap.lines[..],
        [Line { action: Action::Call(_), .. }, Line { action: Action::Return(Return { value: Some(_), .. }), .. }]
    ));
}

#[test]
fn a_call_can_only_give_its_value_where_the_runner_plays_it() {
    for line in ["  expect two() == 2", "  let x = two() + 1", "  let x = [1] | map(two())", "  let x = add(two() + 1)"]
    {
        assert!(parse(&format!("{GIVES}test \"t\" {{\n{line}\n}}\n")).is_err(), "{line}");
    }
}

#[test]
fn a_call_with_nothing_to_return_has_no_value() {
    let defs = "fn log() {\n  wait 1ms\n}\n";
    let error = first_error(&format!("{defs}test \"t\" {{\n  let x = log()\n}}\n"));
    assert_eq!((error.line, error.message.as_str()), (5, "log returns nothing, so there's no value to take from it"));
    // A bare return gives nothing either; later definitions count too.
    let error = first_error(&format!("{GIVES}test \"t\" {{\n  let x = none()\n}}\n"));
    assert!(error.message.contains("none returns nothing"), "{}", error.message);
    assert!(parse("test \"t\" {\n  let x = later()\n}\nfn later() {\n  return 1\n}\n").is_ok());
}

#[test]
fn return_goes_in_a_function() {
    let error = first_error("test \"t\" {\n  return 1\n}\n");
    assert!(error.message.starts_with("return goes in a fn"), "{}", error.message);
    let error = first_error("before each {\n  return\n}\n");
    assert!(error.message.starts_with("return goes in a fn"), "{}", error.message);
    assert!(parse("fn f(a) {\n  for i in 1..3 {\n    return i\n  }\n}\n").is_ok());
}
#[test]
fn a_misplaced_call_says_where_its_value_can_go() {
    let message = |line: &str| first_error(&format!("{GIVES}test \"t\" {{\n{line}\n}}\n")).message;
    assert!(message("  expect two() == 2").starts_with("two(...) can't go here"));
    assert!(message("  let x = two() + 1").contains("take it with let first"));
}

#[test]
fn an_in_window_block_names_its_window() {
    let lines = test_lines(
        "",
        r#"  click #accounts
  wait for window "Accounts" within 3s
  in window "Accounts" {
    click #add
    shot "accounts"
    close window
  }
  wait for window "Accounts" to close
  close window "Settings""#,
    );
    let steps = |line: &Line| match &line.action {
        Action::Step(step) => step.clone(),
        other => panic!("not a step: {other:?}"),
    };
    assert_eq!(
        steps(&lines[1]),
        Step::WaitForWindow(crate::steps::WaitWindow { window: "Accounts".into(), gone: false, timeout: 3000 })
    );
    let window = block(&lines[2]);
    assert_eq!((&window.flow, window.code.as_str()), (&Flow::Window("Accounts".into()), r#"in window "Accounts""#));
    assert_eq!(window.lines.len(), 3);
    assert_eq!(steps(&window.lines[2]), Step::CloseWindow(crate::steps::CloseWindow::default()));
    assert_eq!(
        steps(&lines[3]),
        Step::WaitForWindow(crate::steps::WaitWindow {
            window: "Accounts".into(),
            gone: true,
            timeout: crate::steps::UNTIL_TIMEOUT
        })
    );
    assert_eq!(steps(&lines[4]), Step::CloseWindow(crate::steps::CloseWindow { window: Some("Settings".into()) }));
}

#[test]
fn window_lines_say_what_they_need() {
    let error = |lines: &str| first_error(&format!("test \"t\" {{\n{lines}\n}}\n"));
    assert!(error("  in window {\n  }").message.contains("the window's title in quotes"));
    assert!(error("  in window \"\" {\n  }").message.contains("say which window"));
    assert!(error("  in #accounts {\n  }").message.contains("`window`"));
    assert!(error("  close window #x").message.contains("the window's title in quotes"));
    assert!(error("  wait for window \"A\" to open").message.contains("`close`"));
    // A value named window is read as that value.
    assert!(error("  let window = 3\n  wait for window == 3").message.contains("a script value"));
}
