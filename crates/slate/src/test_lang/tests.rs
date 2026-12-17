use super::*;
use crate::check::{Check, Condition, Count, Number, State, TextTest};
use crate::steps::{self, At, Button, Click, Edge, Place, Point, Scroll};
use crate::tree::{Query, Target};

/// The steps of a file's one test.
fn steps_of(text: &str) -> Vec<Step> {
    let file = parse(text).unwrap_or_else(|errors| panic!("{}", errors[0].pointed()));
    assert_eq!(file.tests.len(), 1);
    file.tests[0]
        .lines
        .iter()
        .map(|line| match &line.action {
            Action::Step(step) => step.clone(),
            other => panic!("not a step: {other:?}"),
        })
        .collect()
}

/// The steps of a test with these lines.
fn steps(lines: &str) -> Vec<Step> {
    steps_of(&format!("test \"t\" {{\n{lines}\n}}\n"))
}

fn step(line: &str) -> Step {
    let mut steps = steps(line);
    assert_eq!(steps.len(), 1, "{line}");
    steps.remove(0)
}

/// The first problem with a test of these lines.
fn error(lines: &str) -> Error {
    errors(&format!("test \"t\" {{\n{lines}\n}}\n")).remove(0)
}

fn errors(text: &str) -> Vec<Error> {
    parse(text).expect_err("it should not read")
}

fn json(text: &str) -> Vec<Step> {
    steps::parse(text).unwrap()
}

fn id(id: &str) -> Target {
    Target::Id(id.into())
}

#[test]
fn the_hello_examples_say_what_their_steps_files_say() {
    let examples = [
        (include_str!("../../examples/hello.nodes.slate"), include_str!("../../examples/hello.nodes.json")),
        (include_str!("../../examples/hello.actions.slate"), include_str!("../../examples/hello.actions.json")),
        (include_str!("../../examples/hello.checks.slate"), include_str!("../../examples/hello.checks.json")),
    ];
    for (slate, steps) in examples {
        // A selector's role is one word; roles match without their spaces.
        assert_eq!(steps_of(slate), json(&steps.replace("\"menu item\"", "\"menuitem\"")));
    }
}

#[test]
fn reads_tests_tags_comments_and_lines() {
    let file = parse(
        r#"// A file of two tests.

test "sends a reply" @smoke @inbox-2 { // the first
  click #send   // a comment after a step
  // a line of comment
  type "a // not a comment" into #message
}
test "second"{
}
"#,
    )
    .unwrap();
    assert_eq!(file.app, None);
    let [first, second] = &file.tests[..] else { panic!("{:?}", file.tests) };
    assert_eq!((first.name.as_str(), first.line), ("sends a reply", 3));
    assert_eq!(first.tags, ["smoke", "inbox-2"]);
    let lines: Vec<usize> = first.lines.iter().map(|line| line.line).collect();
    assert_eq!(lines, [4, 6, 6]);
    assert_eq!(first.lines[2].action, Action::Step(Step::Type("a // not a comment".into())));
    assert_eq!((second.name.as_str(), second.line, second.lines.len()), ("second", 8, 0));
    assert!(second.tags.is_empty());
}

#[test]
fn a_test_says_its_needs_after_its_tags() {
    let file = parse(
        "test \"asks for the camera\" @scan needs fresh-install, camera-unasked {\n  wait 1s\n}\n\
         test \"one\" needs net {\n}\n\
         test \"row ${n}\" needs net for n in 1..2 {\n}\n",
    )
    .unwrap_or_else(|errors| panic!("{}", errors[0].pointed()));
    let [first, second, third] = &file.tests[..] else { panic!("{:?}", file.tests) };
    assert_eq!(first.tags, ["scan"]);
    assert_eq!(first.needs, ["fresh-install", "camera-unasked"]);
    assert_eq!((second.tags.len(), second.needs.as_slice()), (0, ["net".to_owned()].as_slice()));
    assert_eq!(third.needs, ["net"]);
    assert!(third.rows.is_some());
    assert!(file.tests.iter().all(|test| test.lines.len() <= 1));
    let plain = parse("test \"t\" @smoke {\n}\n").unwrap();
    assert!(plain.tests[0].needs.is_empty());
}

#[test]
fn a_test_s_needs_are_names_split_by_commas() {
    let said = |text: &str| errors(text)[0].message.clone();
    assert!(said("test \"t\" needs {\n}\n").contains("a need is letters"));
    assert!(said("test \"t\" needs a, {\n}\n").contains("a need is letters"));
    assert!(said("test \"t\" needs a b {\n}\n").contains("then { at the end of the line"));
    assert!(said("test \"t\" needs a @smoke {\n}\n").contains("tags go before its needs"));
    assert!(said("test \"t\" needs a, a {\n}\n").contains("needs a twice"));
}

#[test]
fn reads_the_app_block() {
    let file = parse(
        r#"app kaepora {
  run "target/debug/kaepora" "--sample"
  size 1280x820
  port 9000
  shown
  reuse false
  env API_URL "http://localhost:8080"
}
test "t" {
}
"#,
    )
    .unwrap();
    let app = file.app.unwrap();
    assert_eq!(app.name.as_deref(), Some("kaepora"));
    assert_eq!(app.run, Some(("target/debug/kaepora".into(), vec!["--sample".into()])));
    assert_eq!(app.size, Some(Size::parse("1280x820").unwrap()));
    assert_eq!((app.port, app.shown, app.reuse), (Some(9000), Some(true), Some(false)));
    assert_eq!(app.env, [("API_URL".into(), "http://localhost:8080".into())]);
    assert_eq!(parse("app {\n}\n").unwrap().app, Some(App { line: 1, ..App::default() }));
}

#[test]
fn app_block_problems() {
    let first = |text: &str| errors(text).remove(0);
    let error = first("app {\n  size big\n}\n");
    assert_eq!((error.line, error.column), (2, 8));
    let error = first("app {\n  run \"a\"\n  run \"b\"\n}\n");
    assert_eq!((error.line, error.column, error.message.as_str()), (3, 3, "the app block says run twice"));
    let error = first("app {\n  colour red\n}\n");
    assert!(error.message.contains("not colour"), "{}", error.message);
    let error = first("app {\n  port 70000\n}\n");
    assert!(error.message.contains("1 to 65535"), "{}", error.message);
    let error = first("app {\n}\napp {\n}\n");
    assert_eq!((error.line, error.message.as_str()), (3, "a file has one app block, and it's on line 1"));
}

#[test]
fn the_app_block_sets_the_time_and_look() {
    let file = parse(
        "app {\n  time 2026-03-14T09:26\n  zone Europe/Berlin  // where\n  appearance dark\n  accent #1E88E5 // blue\n  \
         text_size 1.5\n  locale de-DE\n}\n",
    )
    .unwrap();
    let look = file.app.unwrap().look;
    assert_eq!(
        look.values().collect::<Vec<_>>(),
        [
            ("SLATE_TIME", "2026-03-14T09:26:00"),
            ("SLATE_ZONE", "Europe/Berlin"),
            ("SLATE_APPEARANCE", "dark"),
            ("SLATE_ACCENT", "#1e88e5"),
            ("SLATE_TEXT_SIZE", "1.5"),
            ("SLATE_LOCALE", "de-DE"),
        ]
    );
    let first = |text: &str| errors(text).remove(0);
    let error = first("app {\n  locale de_DE\n}\n");
    assert_eq!((error.line, error.column), (2, 10));
    assert!(error.message.contains("de-DE"), "{}", error.message);
    let error = first("app {\n  accent red\n}\n");
    assert!(error.message.contains("#rrggbb"), "{}", error.message);
    let error = first("app {\n  appearance dark\n  appearance light\n}\n");
    assert_eq!(error.message, "the app block says appearance twice");
    // The pair is told once, on the line that makes it.
    let all = errors("app {\n  time 2026-03-29T02:30\n  zone Europe/Berlin\n  size 800x600\n}\n");
    assert_eq!((all.len(), all[0].line), (1, 3));
    assert!(all[0].message.contains("doesn't exist"), "{}", all[0].message);
}

#[test]
fn every_pointer_step() {
    let click = |place, button, count, modifiers: Option<&str>| {
        Step::Click(Click { place, button, count, modifiers: modifiers.map(Into::into), os: false })
    };
    let node = |name: &str| Place::node(id(name));
    assert_eq!(step("click #send"), click(node("send"), Button::Left, 1, None));
    assert_eq!(step("double click #send"), click(node("send"), Button::Left, 2, None));
    assert_eq!(step("triple click #send"), click(node("send"), Button::Left, 3, None));
    assert_eq!(step("right click #send"), click(node("send"), Button::Right, 1, None));
    assert_eq!(step("middle click #send"), click(node("send"), Button::Middle, 1, None));
    assert_eq!(step("click #row with cmd-shift"), click(node("row"), Button::Left, 1, Some("cmd-shift")));
    assert_eq!(step("click at 120, 40.5"), click(Place::Point(Point { x: 120., y: 40.5 }), Button::Left, 1, None));
    assert_eq!(step("click 120, 40"), click(Place::Point(Point { x: 120., y: 40. }), Button::Left, 1, None));
    assert_eq!(
        step("click #pad at 25%, 75%"),
        click(Place::Node { node: id("pad"), at: Some(At::Point { x: 25., y: 75. }) }, Button::Left, 1, None)
    );
    assert_eq!(step("hover at 10, 20"), json(r#"[{"hover": {"x": 10, "y": 20}}]"#)[0]);
    assert_eq!(step("move to 10, 20"), json(r#"[{"move_to": {"x": 10, "y": 20}}]"#)[0]);
    assert_eq!(step("long press #pad for 1.2s"), json(r#"[{"long_press": {"node": "pad", "duration": 1200}}]"#)[0]);
    assert_eq!(
        step("drag #chip by 40, -10 over 300ms with alt"),
        json(r#"[{"drag": {"from": "chip", "by": {"x": 40, "y": -10}, "duration": 300, "modifiers": "alt"}}]"#)[0]
    );
    assert_eq!(
        step("drag at 1, 2 to #bin at 50%"),
        json(r#"[{"drag": {"from": {"x": 1, "y": 2}, "to": {"node": "bin", "at": 50}}}]"#)[0]
    );
}

#[test]
fn every_scroll() {
    let scroll = |place: Option<Place>| Scroll {
        place,
        dx: 0.,
        dy: 0.,
        ticks: None,
        to: None,
        until: None,
        timeout: steps::SCROLL_TIMEOUT,
        os: false,
    };
    let rows = || Some(Place::node(id("rows")));
    assert_eq!(step("scroll #rows down 2"), Step::Scroll(Scroll { ticks: Some(2.), ..scroll(rows()) }));
    let at = Some(Place::Point(Point { x: 10., y: 20. }));
    assert_eq!(step("scroll at 10, 20 up 3"), Step::Scroll(Scroll { ticks: Some(-3.), ..scroll(at) }));
    assert_eq!(step("scroll until #row-3"), Step::Scroll(Scroll { until: Some(id("row-3")), ..scroll(None) }));
    assert_eq!(error("  scroll up 3").message, "a scroll needs x and y, or a node to scroll over");
    assert_eq!(step("scroll #rows by 0, 120"), Step::Scroll(Scroll { dy: 120., ..scroll(rows()) }));
    assert_eq!(step("scroll #rows to bottom"), Step::Scroll(Scroll { to: Some(Edge::Bottom), ..scroll(rows()) }));
    assert_eq!(
        step("scroll #rows until #row-20 within 5s"),
        Step::Scroll(Scroll { until: Some(id("row-20")), timeout: 5000, ..scroll(rows()) })
    );
    let error = self::error("  scroll #rows to row-3");
    assert!(error.message.contains("scroll until #node"), "{}", error.message);
}

#[test]
fn like_a_finger_goes_to_the_os() {
    let parsed = |line: &str, json: &str| assert_eq!(step(line), self::json(&format!("[{json}]"))[0], "{line}");
    parsed("tap #allow like a finger", r#"{"click": {"node": "allow", "os": true}}"#);
    parsed("tap at 120, 40 like a finger", r#"{"click": {"x": 120, "y": 40, "os": true}}"#);
    parsed("click #send like a finger", r#"{"click": {"node": "send", "os": true}}"#);
    parsed("double click #pad like a finger", r#"{"click": {"node": "pad", "count": 2, "os": true}}"#);
    parsed("long press #pad for 1s like a finger", r#"{"long_press": {"node": "pad", "duration": 1000, "os": true}}"#);
    parsed("scroll #rows by 0, 300 like a finger", r#"{"scroll": {"node": "rows", "dy": 300, "os": true}}"#);
    parsed(
        "drag #chip to #bin over 400ms like a finger",
        r#"{"drag": {"from": "chip", "to": "bin", "duration": 400, "os": true}}"#,
    );
    // Without it, tap stays the node's own press.
    assert_eq!(step("tap #allow"), Step::Press(id("allow")));
    assert_eq!(step("back"), Step::Back);
    assert_eq!(step("home"), Step::Home);
    parsed(r#"tap os "Allow""#, r#"{"tap_os": "Allow"}"#);
    parsed(r#"tap os "Don't Allow" within 3s"#, r#"{"tap_os": {"label": "Don't Allow", "timeout": 3000}}"#);
    assert!(error("  tap os #allow").message.contains("the label the OS shows"));
    assert!(error("  tap os \"\"").message.contains("the label the OS gives it"));
    assert!(error("  tap at 1, 2").message.contains("tap … like a finger"));
    assert!(error("  right click #pad like a finger").message.contains("a tap: the left button"));
    assert!(error("  scroll #rows down 2 like a finger").message.contains("by dx or dy"));
    assert!(error("  click #a like a dog").message.contains("finger"));
}

#[test]
fn press_move_and_release_drag_in_stages() {
    assert_eq!(
        steps("  press #card with alt\n  move to #done over 300ms\n  shot \"mid\"\n  release"),
        json(
            r#"[{"press_at": {"node": "card", "modifiers": "alt"}},
                {"move_to": {"node": "done", "duration": 300}},
                {"shot": "mid"},
                {"release": {}}]"#
        )
    );
    assert_eq!(step("press at 10, 20"), json(r#"[{"press_at": {"x": 10, "y": 20}}]"#)[0]);
    assert_eq!(step("press 10, 20"), json(r#"[{"press_at": {"x": 10, "y": 20}}]"#)[0]);
    assert_eq!(step("press \"Card\""), json(r#"[{"press_at": {"label": "Card"}}]"#)[0]);
    assert_eq!(
        step("press button \"Card\" at 25%"),
        json(r#"[{"press_at": {"node": {"role": "button", "label": "Card"}, "at": 25}}]"#)[0]
    );
    assert_eq!(
        step("move to #pad at 25%, 75%"),
        json(r#"[{"move_to": {"node": "pad", "at": {"x": 25, "y": 75}}}]"#)[0]
    );
}

#[test]
fn press_takes_keys_unless_a_place_follows() {
    for keys in ["cmd-k", "j j enter", "cmd-[", "shift-;", "1", "escape", "cmd-shift-p"] {
        assert_eq!(step(&format!("press {keys}")), Step::Key(keys.into()), "{keys}");
    }
    let file = steps_of("alias card = #card\ntest \"t\" {\n  press card\n  release\n}\n");
    assert!(matches!(&file[0], Step::PressAt(_)), "{file:?}");
}

#[test]
fn every_other_step() {
    assert_eq!(steps("  type \"hi\" into #message"), [Step::Focus(id("message")), Step::Type("hi".into())]);
    assert_eq!(step("type \"tab\\there\""), Step::Type("tab\there".into()));
    assert_eq!(step("press cmd-k  j enter"), Step::Key("cmd-k  j enter".into()));
    assert_eq!(step("tap #send"), Step::Press(id("send")));
    assert_eq!(step("focus #send"), Step::Focus(id("send")));
    assert_eq!(step("clear #message"), Step::Clear(id("message")));
    assert_eq!(step("set #volume to -2.5"), json(r#"[{"set_value": {"node": "volume", "value": -2.5}}]"#)[0]);
    assert_eq!(step("unhover #pad"), Step::Unhover(id("pad")));
    assert_eq!(
        step("choose \"Pear\" within 2s"),
        json(r#"[{"choose": {"option": {"label": "Pear"}, "timeout": 2000}}]"#)[0]
    );
    assert_eq!(step("menu \"View > Hide Sidebar\""), Step::Menu("View > Hide Sidebar".into()));
    assert_eq!(step("menus \"bar\""), Step::Menus("bar".into()));
    assert_eq!(step("resize 800x500"), Step::Resize(Size::parse("800x500").unwrap()));
    assert_eq!(step("wait 1s"), Step::Wait(1000));
    assert_eq!(step("shot \"after\""), Step::Shot("after".into()));
    assert_eq!(step("tree \"after\""), Step::Tree("after".into()));
    assert_eq!(
        step("compare \"card\" of #card tolerance 4 allow 0.5% mask #clock mask \"Now\""),
        json(
            r#"[{"compare": {"name": "card", "node": "card", "tolerance": 4, "allow_percent": 0.5,
                "mask": ["clock", {"label": "Now"}]}}]"#
        )[0]
    );
    assert_eq!(step("compare \"window\""), json(r#"[{"compare": "window"}]"#)[0]);
}

#[test]
fn check_accessibility_is_a_step() {
    assert_eq!(step("check accessibility"), json(r#"[{"accessibility": {}}]"#)[0]);
    assert_eq!(
        step("check accessibility skip \"a11y.skip\""),
        json(r#"[{"accessibility": {"skip": "a11y.skip"}}]"#)[0]
    );
    assert_eq!(step("check accessibility").describe(), "check accessibility");
    assert!(error("check contrast").message.contains("accessibility"), "{}", error("check contrast").message);
    assert!(error("check accessibility skip").message.contains("skip file"));
    assert!(steps::parse(r#"[{"accessibility": {"skip": " "}}]"#).is_err());
}

#[test]
fn recordings() {
    let file = parse("test \"t\" {\n  record \"run\" as gif\n  record \"b\"\n  stop record \"run\"\n}\n").unwrap();
    let actions: Vec<&Action> = file.tests[0].lines.iter().map(|line| &line.action).collect();
    assert_eq!(
        actions,
        [
            &Action::Record { name: "run".into(), format: Some(Video::Gif) },
            &Action::Record { name: "b".into(), format: None },
            &Action::StopRecord("run".into()),
        ]
    );
    let error = error("  stop record \"run\"");
    assert_eq!((error.line, error.message.as_str()), (2, "no recording called \"run\" is running"));
    assert!(self::error("  record \"a/b\"").message.contains("can't name a recording"));
    assert!(self::error("  record \"a\" as avi").message.contains("gif or mp4"));
}

#[test]
fn settle_turns_the_wait_after_each_act_off_and_on() {
    let file = parse("test \"t\" {\n  settle off\n  click #send\n  settle on\n}\n").unwrap();
    let actions: Vec<&Action> = file.tests[0].lines.iter().map(|line| &line.action).collect();
    assert_eq!(actions[0], &Action::Settle(false));
    assert_eq!(actions[2], &Action::Settle(true));
    let error = error("  settle later");
    assert_eq!((error.line, error.message.as_str()), (2, "settle is off or on, not later"));
    assert!(self::error("  settle").message.contains("off or on"));
}

#[test]
fn every_condition() {
    let expect = |line: &str| match step(&format!("expect {line}")) {
        Step::Expect(check) => check,
        other => panic!("{other:?}"),
    };
    let check = |node: Target, condition| Check { node, condition };
    let select = |text: &str| Target::Select(crate::select::Selector::parse(text).unwrap());
    assert_eq!(expect("#send"), check(id("send"), Condition::Exists));
    assert_eq!(expect("#send is disabled"), check(id("send"), Condition::Is { state: State::Disabled, not: false }));
    assert_eq!(expect("#send is not checked"), check(id("send"), Condition::Is { state: State::Checked, not: true }));
    assert_eq!(expect("#send is selected").condition, Condition::Is { state: State::Selected, not: false });
    assert_eq!(expect("#m is empty").condition, Condition::Text { test: TextTest::Empty, not: false });
    assert_eq!(expect("text(#m) is not empty").condition, Condition::Text { test: TextTest::Empty, not: true });
    assert_eq!(
        expect("text(#m) matches /sent \\/ \\d+/i").condition,
        Condition::Text { test: TextTest::Matches(regex::Regex::new("(?i)sent / \\d+").unwrap()), not: false }
    );
    assert_eq!(expect("count(row in #list) > 2"), check(select("row in #list"), Condition::Count(Count::AtLeast(3))));
    assert_eq!(expect("count(#row) < 2").condition, Condition::Count(Count::AtMost(1)));
    assert_eq!(expect("number(#unread) == 4").condition, Condition::Value(Number::Is(4.)));
    assert_eq!(expect("number(#unread) between -1 and 2.5").condition, Condition::Value(Number::Between(-1., 2.5)));
    // `text` without a ( is a role, and a selector.
    assert_eq!(
        expect("text \"Hello\""),
        check(
            Target::Match(Query { id: None, role: Some("text".into()), label: Some("Hello".into()) }),
            Condition::Exists
        )
    );
    let wait = step("wait for text(#status) == \"Sent\" within 2s");
    assert_eq!(
        wait,
        Step::Until(steps::Until {
            node: id("status"),
            condition: Condition::Text { test: TextTest::Equals("Sent".into()), not: false },
            timeout: 2000,
        })
    );
    assert_eq!(step("wait for #sent"), Step::Until(steps::Until::exists(id("sent"), steps::UNTIL_TIMEOUT)));
}

#[test]
fn wait_for_idle_waits_ten_seconds_unless_it_says() {
    assert_eq!(step("wait for idle"), Step::Idle(steps::Idle::default()));
    assert_eq!(step("wait for idle within 3s"), Step::Idle(steps::Idle { timeout: 3000 }));
    assert_eq!(step("wait for #idle"), Step::Until(steps::Until::exists(id("idle"), steps::UNTIL_TIMEOUT)));
}

#[test]
fn shows_reads_the_text_after_any_selector() {
    let expect = |line: &str| match step(&format!("expect {line}")) {
        Step::Expect(check) => check,
        other => panic!("{other:?}"),
    };
    let shows = |text: &str| Condition::Shows(text.into());
    assert_eq!(expect("#unread-badge shows \"3\""), Check { node: id("unread-badge"), condition: shows("3") });
    let row = expect("row in #inbox first shows \"Re: lunch\"");
    assert_eq!((row.node.describe().as_str(), row.condition), ("row in #inbox first", shows("Re: lunch")));
    assert_eq!(
        step("wait for #status shows \"Saved\" within 3s"),
        Step::Until(steps::Until { node: id("status"), condition: shows("Saved"), timeout: 3000 })
    );
    let error = error("  expect #badge shows 3");
    assert!(error.message.contains("the text it shows in quotes"), "{}", error.message);
    let error = self::error("  expect #badge shows \"  \"");
    assert_eq!(
        (error.column, error.message.as_str()),
        (23, "shows takes the text drawn in the node, like \"Saved\", not empty text")
    );
}

#[test]
fn condition_problems() {
    let error = error("  expect #send is shiny");
    assert_eq!((error.line, error.column), (2, 19));
    assert!(error.message.starts_with("shiny isn't a state"), "{}", error.message);
    let error = self::error("  expect count(#row) < 0");
    assert_eq!(error.message, "there can't be fewer than 0 nodes");
    let error = self::error("  expect number(#n) >= 2");
    assert!(error.message.contains("number(...) takes"), "{}", error.message);
    let error = self::error("  expect text(#n) matches /(/");
    assert_eq!(error.column, 27);
    assert!(error.message.contains("isn't a regex"), "{}", error.message);
    let error = self::error("  expect text(#n) matches /a/q");
    assert!(error.message.contains("not q"), "{}", error.message);
    let error = self::error("  expect count(#n == 2");
    assert!(error.message.contains("expected `)`"), "{}", error.message);
}

#[test]
fn errors_name_their_line_and_column() {
    let error = error("  click #send\n  wiggle #send");
    assert_eq!((error.line, error.column), (3, 3));
    assert!(error.message.starts_with("`wiggle` isn't a step"), "{}", error.message);
    assert_eq!(error.pointed(), format!("3:3: {}\n    wiggle #send\n    ^", error.message));

    let error = self::error("  wait 300");
    assert_eq!((error.line, error.column), (2, 8));
    let error = self::error("  click #send extra");
    assert_eq!(
        (error.line, error.column, error.message.as_str()),
        (2, 15, "expected the end of the line, not `extra`")
    );
    // A selector's own problems point into the line.
    let error = self::error("  click button \"Send");
    assert_eq!((error.line, error.column), (2, 16), "{}", error.message);
    // Checked as a steps file's step is.
    let error = self::error("  click #a with hyper");
    assert_eq!((error.line, error.column), (2, 3));
    assert!(error.message.contains("hyper"), "{}", error.message);
    let error = self::error("  click #a at 120%");
    assert!(error.message.contains("0 to 100") || error.message.contains("100"), "{}", error.message);
}

#[test]
fn finds_every_problem_at_once() {
    let errors = errors("test \"a\" {\n  wiggle\n  click\n}\nnonsense\ntest \"a\" {\n}\n");
    let at: Vec<(usize, usize)> = errors.iter().map(|error| (error.line, error.column)).collect();
    assert_eq!(at, [(2, 3), (3, 8), (5, 1), (6, 6)]);
    assert_eq!(errors[3].message, "there's already a test called \"a\", on line 1");
}

#[test]
fn block_problems() {
    let first = |text: &str| errors(text).remove(0);
    assert_eq!(first("test \"a\" {\n  click #a\n").message, "this test has no closing }");
    let error = first("test \"a\" {\n  click #a\ntest \"b\" {\n}\n");
    assert_eq!((error.line, error.message.as_str()), (3, "this test (line 1) has no closing } before this"));
    assert_eq!(first("}\n").message, "this } closes nothing");
    let error = first("test a {\n}\n");
    assert_eq!((error.line, error.column), (1, 6));
    // The lines of a test that didn't open aren't read as more problems.
    assert_eq!(errors("test \"a\"\n  click #a\n}\ntest \"b\" {\n  wiggle\n}\n").len(), 2);
    let error = first("test \"a\"\n  click #a\n}\n");
    assert!(error.message.contains("{ at the end of the line"), "{}", error.message);
    let error = first("test \"a\" { click #a }\n");
    assert_eq!((error.column, error.message.as_str()), (12, "a block's lines go after its {, each on its own line"));
    let error = first("test \"a\" @ {\n}\n");
    assert!(error.message.starts_with("a tag is"), "{}", error.message);
    assert!(first("test \"../a\" {\n}\n").message.contains("can't name a test"));
    assert!(first("test \"\" {\n}\n").message.contains("can't be empty"));
    let error = first("test \"a\" {\n  shot \"x\"\n  tree \"x\"\n}\n");
    assert_eq!((error.line, error.column), (3, 3));
    assert_eq!(error.message, "there's already a shot, menus, tree or compare called \"x\", on line 2");
}

/// The value lines of a test with these lines, as their statements.
fn values_of(lines: &str) -> Vec<values::Statement> {
    let file =
        parse(&format!("test \"t\" {{\n{lines}\n}}\n")).unwrap_or_else(|errors| panic!("{}", errors[0].pointed()));
    file.tests[0]
        .lines
        .iter()
        .filter_map(|line| match &line.action {
            Action::Value(eval) => Some(eval.statement.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn value_lines() {
    use values::{Compare, Cond, Expr, Op, Read, Statement, Test};
    let lines = values_of(
        r#"  let unread = number(#unread-badge)
  click #mark-read
  expect number(#unread-badge) == unread - 1
  wait for unread > 0 within 2s
  let names = ["Ann", "Bo"]
  type names | first into #to
  set #volume to unread * 10
  assume [1, 2] contains 2"#,
    );
    let badge = || Expr::Read(Read::Number, Target::Id("unread-badge".into()));
    let unread = || Box::new(Expr::Var("unread".into()));
    assert_eq!(lines[0], Statement::Let { name: "unread".into(), value: badge() });
    assert_eq!(
        lines[1],
        Statement::Expect {
            cond: Cond {
                left: badge(),
                test: Some(Test::Compare(
                    Compare::Equal,
                    Expr::Math(unread(), Op::Subtract, Box::new(Expr::Number(1.)))
                )),
                not: false,
            },
            within: None,
        }
    );
    assert!(matches!(lines[2], Statement::Expect { within: Some(2000), .. }));
    assert!(matches!(&lines[4], Statement::Type(Expr::Pipe(..))));
    assert!(matches!(&lines[5], Statement::Set { node: Target::Id(id), value: Expr::Math(..) } if id == "volume"));
    assert!(matches!(&lines[6], Statement::Assume(Cond { left: Expr::List(_), .. })));
    assert_eq!(lines.len(), 7);

    // `type into` focuses first; text in quotes and plain checks stay steps.
    let file = parse("test \"t\" {\n  let n = 3\n  type n into #to\n}\n").unwrap();
    assert!(matches!(file.tests[0].lines[1].action, Action::Step(Step::Focus(_))));
    assert!(matches!(file.tests[0].lines[2].action, Action::Value(_)));
    assert_eq!(step("  type \"hi\""), Step::Type("hi".into()));
    assert!(matches!(step("  set #volume to 40"), Step::SetValue(_)));
    assert!(matches!(step("  expect count(row) == 3"), Step::Expect(_)));
    assert!(matches!(step("  wait for \"Clicked 2 times\""), Step::Until(_)));
}

#[test]
fn value_line_problems() {
    // A variable is known from its let on, in its own test only.
    let error = error("  expect unread == 3");
    assert_eq!((error.line, error.column), (2, 10));
    assert!(error.message.contains("`unread` isn't a variable"), "{}", error.message);
    // A node check's own problem shows as one.
    let error = self::error("  expect row in #list is shiny");
    assert!(error.message.starts_with("shiny isn't a state"), "{}", error.message);
    let error = self::error("  expect #send extra");
    assert_eq!(error.column, 16);
    let error = self::error("  expect number(#badge) == unread - 1");
    assert_eq!(error.column, 28);
    assert!(error.message.contains("`unread` isn't a variable"), "{}", error.message);
    let found = errors("test \"a\" {\n  let n = 1\n}\ntest \"b\" {\n  type n\n}\n");
    assert_eq!((found[0].line, found[0].column), (5, 8));
    // A let with a problem doesn't make every later use one too.
    let found = errors("test \"a\" {\n  let n = wiggle\n  type n\n}\n");
    assert_eq!(found.len(), 1);
    let error = self::error("  let count = 3");
    assert!(error.message.contains("the language's own"), "{}", error.message);
    let error = self::error("  let n = [1, 2] | wiggle");
    assert_eq!(error.column, 20);
}

#[test]
fn log_and_save_read_as_value_lines() {
    let file = parse(
        "test \"t\" {\n  let users = file json \"users.json\"\n  log users[0]\n  save users to \"users ${users[0].id}.json\"\n}\n",
    )
    .unwrap_or_else(|errors| panic!("{}", errors[0].pointed()));
    let lines = &file.tests[0].lines;
    let Action::Value(log) = &lines[1].action else { panic!("a value line: {:?}", lines[1].action) };
    assert!(matches!(log.statement, values::Statement::Log(_)));
    let Action::Fill(fill) = &lines[2].action else { panic!("a fill: {:?}", lines[2].action) };
    let Action::Value(save) = &*fill.action else { panic!("a value line") };
    assert!(matches!(&save.statement, values::Statement::Save { name, .. } if name.ends_with(".json")));
}

#[test]
fn log_and_save_say_what_is_wrong() {
    assert!(error("log").message.contains("a value"), "log needs a value");
    let said = error("let a = 1\nsave a \"a.json\"").message;
    assert!(said.contains("to"), "{said}");
    let said = error("let a = 1\nsave a to \"a.png\"").message;
    assert!(said.contains(".json, .csv or .txt"), "{said}");
    let said = error("let a = 1\nsave a to \"../a.json\"").message;
    assert!(said.contains("can't name a file"), "{said}");
    let said = error("let file = 1").message;
    assert!(said.contains("language's own"), "{said}");
}
