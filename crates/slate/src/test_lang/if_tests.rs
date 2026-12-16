//! `if`, `else if` and `else` blocks.

use super::*;
use crate::check::{Condition, State};
use crate::steps::Step;
use crate::tree::Target;

fn file(text: &str) -> File {
    parse(text).unwrap_or_else(|errors| panic!("{}", errors[0].pointed()))
}

fn messages(text: &str) -> Vec<String> {
    parse(text).expect_err("it should not read").iter().map(ToString::to_string).collect()
}

/// The one test's lines.
fn test_lines(lines: &str) -> Vec<Line> {
    file(&format!("test \"t\" {{\n{lines}\n}}\n")).tests.remove(0).lines
}

fn block(line: &Line) -> &Block {
    match &line.action {
        Action::Block(block) => block,
        other => panic!("not a block: {other:?}"),
    }
}

/// An if block's branches: each one's line, code, guard and lines.
fn branches(line: &Line) -> Vec<(usize, &str, &Option<Guard>, &[Line])> {
    let chain = block(line);
    assert_eq!(chain.flow, Flow::If);
    chain
        .lines
        .iter()
        .map(|branch| {
            let block = block(branch);
            let Flow::Branch(guard) = &block.flow else { panic!("not a branch: {:?}", block.flow) };
            (branch.line, block.code.as_str(), guard, block.lines.as_slice())
        })
        .collect()
}

#[test]
fn an_if_reads_its_branches_in_order() {
    let lines = test_lines(
        "  let unread = 4\n  if #banner is visible within 2s {\n    tap #close\n  } else if unread > 3 {\n    click #mark-read\n    shot \"marked\"\n  } else {\n    shot \"quiet\"\n  }\n  tap #done",
    );
    assert_eq!(lines.len(), 3, "the let, the if and the tap after it");
    assert_eq!(lines[1].line, 3);
    assert_eq!(block(&lines[1]).code, "if #banner is visible within 2s");
    let read = branches(&lines[1]);
    assert_eq!(read.len(), 3);

    let (line, code, guard, inner) = read[0];
    assert_eq!((line, code), (3, "if #banner is visible within 2s"));
    let Some(Guard { ask: Ask::Node(check), within: Some(2000) }) = guard else { panic!("{guard:?}") };
    assert_eq!(check.node, Target::Id("banner".into()));
    assert_eq!(check.condition, Condition::Is { state: State::Visible, not: false });
    assert!(matches!(inner, [Line { action: Action::Step(Step::Press(_)), line: 4 }]));

    let (line, code, guard, inner) = read[1];
    assert_eq!((line, code), (5, "else if unread > 3"));
    assert!(matches!(guard, Some(Guard { ask: Ask::Value(_), within: None })), "{guard:?}");
    assert_eq!(inner.len(), 2);

    let (line, code, guard, inner) = read[2];
    assert_eq!((line, code, guard), (8, "else", &None));
    assert!(matches!(inner, [Line { action: Action::Step(Step::Shot(name)), line: 9 }] if name == "quiet"));
    assert_eq!(lines[2].line, 11);
}

#[test]
fn an_if_alone_or_with_an_else_and_one_inside_another() {
    let lines = test_lines("  if count(row in #list) > 2 {\n    tap #more\n  }");
    let read = branches(&lines[0]);
    assert_eq!(read.len(), 1);
    // A node check as expect reads it: a step's check, not a value.
    assert!(matches!(read[0].2, Some(Guard { ask: Ask::Node(_), within: None })));

    let lines = test_lines(
        "  if #a {\n    if #b {\n      tap #b\n    } else {\n      tap #c\n    }\n  } else {\n    tap #d\n  }",
    );
    let outer = branches(&lines[0]);
    assert_eq!(outer.len(), 2);
    let inner = branches(&outer[0].3[0]);
    assert_eq!(inner.iter().map(|branch| branch.0).collect::<Vec<_>>(), [3, 5]);
}

#[test]
fn ifs_go_in_functions_and_hooks_and_see_the_test() {
    let read = file(
        "fn close() {\n  if #banner {\n    tap #close\n  }\n}\nafter each {\n  if test.status == \"failed\" {\n    shot \"fail\"\n  }\n}\ntest \"t\" {\n  close()\n}\n",
    );
    assert_eq!(branches(&read.functions[0].lines[0]).len(), 1);
    let hook = &read.hooks[0];
    let (_, code, guard, _) = branches(&hook.lines[0])[0];
    assert_eq!(code, "if test.status == \"failed\"");
    assert!(matches!(guard, Some(Guard { ask: Ask::Value(_), .. })));
}

#[test]
fn a_branch_s_let_is_its_own() {
    // Known in its branch.
    test_lines("  if #a {\n    let n = 1\n    expect n == 1\n  }");
    // Not after it, nor in the next branch: it may not have played.
    let said =
        messages("test \"t\" {\n  if #a {\n    let n = 1\n  } else {\n    expect n == 1\n  }\n  expect n == 1\n}\n");
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].starts_with("5:12: `n` isn't a variable"), "{said:?}");
    assert!(said[1].starts_with("7:10: `n` isn't a variable"), "{said:?}");
    // One from before the if is known in it.
    test_lines("  let n = 1\n  if n == 1 {\n    expect n == 1\n  }");
}

#[test]
fn problems_in_ifs_say_where() {
    let one = |lines: &str| {
        let said = messages(&format!("test \"t\" {{\n{lines}\n}}\n"));
        assert_eq!(said.len(), 1, "{said:?}");
        said.into_iter().next().unwrap()
    };
    // A condition with a problem says it as expect does.
    assert_eq!(
        one("  if #a is wiggly {\n    tap #a\n  }"),
        "2:12: wiggly isn't a state: is visible, hidden, enabled, disabled, focused, checked, selected, expanded, busy, invalid, current or empty"
    );
    assert!(one("  if nope == 3 {\n    tap #a\n  }").contains("`nope` isn't a variable"));
    // Its } closes the test, so the test's own } closes nothing.
    let said = messages("test \"t\" {\n  } else if #a {\n    tap #a\n  }\n}\n");
    assert_eq!(said, ["2:3: this test isn't an if block, so no else goes after it", "5:1: this } closes nothing"]);
    assert_eq!(
        one("  if #a {\n    tap #a\n  }\n  else {\n    tap #b\n  }"),
        "5:3: else goes on the line of its if block's }, like } else {"
    );
    assert_eq!(
        one("  if #a {\n    tap #a\n  } else {\n    tap #b\n  } else if #c {\n    tap #c\n  }"),
        "6:5: an if block's else is its last branch: else if goes before it"
    );
    assert!(one("  if #a {\n    tap #a\n  } else when #b {\n    tap #b\n  }").starts_with("4:10: expected {, or if"));
    let open = one("  if #a\n    tap #a");
    assert!(open.starts_with("2:8: the block's first line goes before a {"), "{open}");
    // An else in another kind of block.
    assert_eq!(
        one("  retry 1 time {\n    tap #a\n  } else {\n    tap #b\n  }"),
        "4:3: this retry block isn't an if block, so no else goes after it"
    );
    // A bad branch's lines are passed over, and the file goes on.
    let said = messages(
        "test \"t\" {\n  if #a is wiggly {\n    tap #a\n  } else {\n    wiggle\n  }\n}\ntest \"u\" {\n  wiggle\n}\n",
    );
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[1].starts_with("9:"), "{said:?}");
    // Names saved in any branch are the test's.
    assert!(one("  shot \"a\"\n  if #a {\n    shot \"a\"\n  }").contains("already a shot"));
}

#[test]
fn if_and_else_name_nothing_else() {
    let said = messages("alias if = #a\ntest \"t\" {\n  tap #a\n}\n");
    assert!(said[0].contains("one of the language's own words"), "{said:?}");
    let said = messages("fn else() {\n  tap #a\n}\n");
    assert!(said[0].contains("one of the language's own words"), "{said:?}");
}
