//! What `expect` and `wait for` check, in the language's own form:
//!
//! ```text
//! #send                                 some node matches
//! #send is enabled                      visible, hidden, enabled, or a state: selected, checked, expanded,
//!                                       disabled, focused, busy, invalid, current
//! #send is not focused
//! textbox "Message" is empty            its text is empty; is not empty
//! text(#status) == "Sent"               also !=
//! text(#status) contains "Sent"         also starts with and matches /regex/i, each with not before it
//! count(row in #list) == 3              also >=, <=, >, < and between 2 and 5
//! number(#unread) == 4                  the node's text as a number: ==, >, < and between 1 and 9
//! #unread-badge shows "3"               the text drawn in the node's area contains it, read
//!                                       from the screen, not the tree
//! ```

use regex::Regex;

use crate::check::{Check, Condition, Count, Number, STATES, TextTest};

use super::Error;
use super::cursor::Cursor;

/// A check: a selector and what should hold for what it matches.
pub(super) fn check(cursor: &mut Cursor) -> Result<Check, Error> {
    match function(cursor) {
        Some("count") => count(cursor),
        Some("number") => number(cursor),
        Some("text") => text(cursor),
        _ => {
            let node = cursor.target()?;
            let condition = if cursor.eat("is") {
                is(cursor)?
            } else if cursor.eat("shows") {
                shows(cursor)?
            } else {
                Condition::Exists
            };
            Ok(Check { node, condition })
        }
    }
}

/// `count(`, `number(` or `text(` next: the word, the `(` taken.
fn function<'a>(cursor: &mut Cursor<'a>) -> Option<&'a str> {
    let word = cursor.peek_word().filter(|word| matches!(*word, "count" | "number" | "text"))?;
    let at = cursor.here();
    cursor.eat(word);
    if cursor.eat_mark("(") {
        Some(word)
    } else {
        // A role called `text`, say: read it as a selector.
        cursor.rewind(at);
        None
    }
}

/// The selector inside `name(...)`.
fn inside(cursor: &mut Cursor) -> Result<crate::tree::Target, Error> {
    let node = cursor.target()?;
    cursor.expect_mark(")")?;
    Ok(node)
}

/// After `is`: `not`, then a state or `empty`.
fn is(cursor: &mut Cursor) -> Result<Condition, Error> {
    let not = cursor.eat("not");
    let at = cursor.here();
    let word = cursor.word("a state, like enabled, or empty")?;
    if word == "empty" {
        return Ok(Condition::Text { test: TextTest::Empty, not });
    }
    match STATES.iter().find(|(name, _)| *name == word) {
        Some((_, state)) => Ok(Condition::Is { state: *state, not }),
        None => {
            let names: Vec<&str> = STATES.iter().map(|(name, _)| *name).collect();
            Err(cursor.error_at(at, format!("{word} isn't a state: is {} or empty", names.join(", "))))
        }
    }
}

/// After `shows`: the text drawn in the node, in quotes.
fn shows(cursor: &mut Cursor) -> Result<Condition, Error> {
    let at = cursor.here();
    let condition = Condition::Shows(cursor.string("the text it shows in quotes, like shows \"Saved\"")?);
    condition.check().map_err(|problem| cursor.error_at(at, problem))?;
    Ok(condition)
}

/// The comparison next: `==`, `!=`, `>=`, `<=`, `>` or `<`, or `between`.
fn comparison<'a>(cursor: &mut Cursor<'a>) -> Option<&'a str> {
    ["==", "!=", ">=", "<=", ">", "<"]
        .into_iter()
        .find(|mark| cursor.eat_mark(mark))
        .or_else(|| cursor.eat("between").then_some("between"))
}

fn count(cursor: &mut Cursor) -> Result<Check, Error> {
    let node = inside(cursor)?;
    let at = cursor.here();
    let wanted = "==, >=, <=, >, < or between after count(...)";
    let compare = comparison(cursor).ok_or_else(|| cursor.expected(wanted))?;
    let what = "how many nodes";
    let count = match compare {
        "==" => Count::Is(cursor.count(what)?),
        ">=" => Count::AtLeast(cursor.count(what)?),
        "<=" => Count::AtMost(cursor.count(what)?),
        ">" => Count::AtLeast(cursor.count(what)? + 1),
        "<" => {
            let less = cursor.count(what)?;
            Count::AtMost(less.checked_sub(1).ok_or_else(|| cursor.error_at(at, "there can't be fewer than 0 nodes"))?)
        }
        "between" => {
            let low = cursor.count(what)?;
            cursor.expect("and")?;
            Count::Between(low, cursor.count(what)?)
        }
        _ => return Err(cursor.error_at(at, format!("count(...) takes {wanted}"))),
    };
    Ok(Check { node, condition: Condition::Count(count) })
}

fn number(cursor: &mut Cursor) -> Result<Check, Error> {
    let node = inside(cursor)?;
    let at = cursor.here();
    let wanted = "==, >, < or between after number(...)";
    let compare = comparison(cursor).ok_or_else(|| cursor.expected(wanted))?;
    let what = "a number";
    let number = match compare {
        "==" => Number::Is(cursor.number(what)?),
        ">" => Number::Greater(cursor.number(what)?),
        "<" => Number::Less(cursor.number(what)?),
        "between" => {
            let low = cursor.number(what)?;
            cursor.expect("and")?;
            Number::Between(low, cursor.number(what)?)
        }
        _ => return Err(cursor.error_at(at, format!("number(...) takes {wanted}"))),
    };
    Ok(Check { node, condition: Condition::Value(number) })
}

fn text(cursor: &mut Cursor) -> Result<Check, Error> {
    let node = inside(cursor)?;
    let wanted = "==, !=, contains, starts with, matches or is empty after text(...)";
    let condition = |test, not| Ok(Check { node: node.clone(), condition: Condition::Text { test, not } });
    if cursor.eat_mark("==") {
        return condition(TextTest::Equals(cursor.string("the text in quotes")?), false);
    }
    if cursor.eat_mark("!=") {
        return condition(TextTest::Equals(cursor.string("the text in quotes")?), true);
    }
    if cursor.eat("is") {
        let not = cursor.eat("not");
        cursor.expect("empty")?;
        return condition(TextTest::Empty, not);
    }
    let not = cursor.eat("not");
    let test = match cursor.peek_word() {
        Some("contains") => {
            cursor.eat("contains");
            TextTest::Contains(cursor.string("the text in quotes")?)
        }
        Some("starts") => {
            cursor.eat("starts");
            cursor.expect("with")?;
            TextTest::StartsWith(cursor.string("the text in quotes")?)
        }
        Some("matches") => {
            cursor.eat("matches");
            let pattern_at = cursor.here();
            let pattern = cursor.regex("a regex, like /sent \\d+/i")?;
            let regex = Regex::new(&pattern)
                .map_err(|error| cursor.error_at(pattern_at, format!("/{pattern}/ isn't a regex: {error}")))?;
            TextTest::Matches(regex)
        }
        _ if not => return Err(cursor.expected("contains, starts with or matches after not")),
        _ => return Err(cursor.expected(wanted)),
    };
    condition(test, not)
}
