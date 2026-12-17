//! Completions: the words a line can start with where it is (top level, an
//! app block, a test or function), then selectors' parts, ids from the
//! running app, and the file's functions, screens, fields and aliases.

use lsp_types::{CompletionItem, CompletionItemKind, InsertTextFormat};
use slate::tree::{Node, Tree};

use crate::scan::{Kind, Outline};
use crate::stages;
use crate::vars::{self, Kept, RunVar};
use crate::{find, text};

/// What a line can start with at the top of a file.
const TOP: &[(&str, &str, &str)] = &[
    ("test", "test \"${1:name}\" {\n\t$0\n}", "a test"),
    (
        "test for",
        "test \"${1:name} \\${${2:row}.${3:id}}\" for ${2:row} in ${4:file json \"rows.json\"} {\n\t$0\n}",
        "a test played once per row of data",
    ),
    ("app", "app ${1:name} {\n\trun \"${2:path}\"\n}", "the app to drive"),
    ("fn", "fn ${1:name}(${2}) {\n\t$0\n}", "a function tests call"),
    ("screen", "screen ${1:name} = ${2:#id} {\n\t${3:field} = ${4:selector}\n}", "a screen's selectors by name"),
    ("alias", "alias ${1:name} = ${2:selector}", "a name for a selector"),
    ("import", "import \"${1:helpers.slate}\"", "another file's functions, screens and aliases"),
];

/// What an app block holds.
const APP: &[(&str, &str, &str)] = &[
    ("run", "run \"${1:path}\"", "the command that starts the app"),
    ("size", "size ${1:800}x${2:500}", "the window's size"),
    ("port", "port ${1:9000}", "the port the app serves on"),
    ("shown", "shown ${1:selector}", "a node that shows once the app is up"),
    ("reuse", "reuse", "drive an app already running"),
    ("env", "env ${1:NAME} = \"${2:value}\"", "an environment variable for the app"),
    ("time", "time ${1:2026-03-14T09:26}", "the time the app's clock shows"),
    ("zone", "zone ${1:Europe/Berlin}", "the app's time zone"),
    ("appearance", "appearance ${1|light,dark|}", "light or dark"),
    ("accent", "accent ${1:#1e88e5}", "the accent colour"),
    ("text_size", "text_size ${1:1.5}", "the text size, as a scale of the default"),
    ("locale", "locale ${1:de-DE}", "the language and region"),
];

/// What a test's or function's line can start with.
const STEPS: &[(&str, &str, &str)] = &[
    ("click", "click ${1:selector}", "left click in the middle of a node"),
    ("double click", "double click ${1:selector}", "double click a node"),
    ("right click", "right click ${1:selector}", "right click a node"),
    ("hover", "hover ${1:selector}", "the pointer onto a node"),
    ("unhover", "unhover ${1:selector}", "the pointer out of the window"),
    ("move to", "move to ${1:selector}", "the pointer onto a node or point; with a press held, a drag's moves"),
    ("long press", "long press ${1:selector} for ${2:1s}", "hold a node down"),
    ("tap", "tap ${1:selector}", "a node's own press action"),
    ("tap like a finger", "tap ${1:selector} like a finger", "a real tap the phone's OS sends"),
    ("back", "back", "the phone's Back button"),
    ("home", "home", "the phone's Home button"),
    ("tap os", "tap os \"${1:Allow}\"", "what the phone's OS draws, by its label: a permission prompt's button"),
    ("focus", "focus ${1:selector}", "focus a node"),
    ("type", "type \"${1:text}\" into ${2:selector}", "type text, into a node"),
    ("press", "press ${1:cmd-k}", "keys, as the app's keymap reads them"),
    ("press and hold", "press ${1:selector}", "the button down on a node, held until a release"),
    ("release", "release", "let go of the button a press holds"),
    ("clear", "clear ${1:selector}", "empty a text field"),
    ("set", "set ${1:selector} to ${2:value}", "a node's value"),
    ("choose", "choose ${1:selector} from ${2:selector}", "pick from a menu"),
    ("scroll", "scroll ${1:selector} ${2|down,up|} ${3:2}", "wheel ticks"),
    ("scroll until", "scroll until ${1:selector} within ${2:5s}", "scroll until a node shows"),
    ("drag", "drag ${1:selector} to ${2:selector}", "drag a node onto another"),
    ("drop", "drop \"${1:file}\" on ${2:selector}", "files dropped from outside"),
    ("menu", "menu \"${1:View > Item}\"", "a menu item by its path"),
    ("resize", "resize ${1:800}x${2:500}", "the window's size"),
    ("wait", "wait ${1:300ms}", "wait a while"),
    ("wait for", "wait for ${1:selector} within ${2:3s}", "until a check holds"),
    ("wait for idle", "wait for idle within ${1:3s}", "until nothing is left to draw, animate or load"),
    ("wait for window", "wait for window \"${1:title}\" within ${2:3s}", "until a window with that title is open"),
    ("wait for window to close", "wait for window \"${1:title}\" to close", "until the window is closed"),
    ("close window", "close window", "close the window an in window block is in, or one by its title"),
    ("expect", "expect ${1:selector}", "a check holds now"),
    ("assume", "assume ${1:value} == ${2:value}", "a script value holds, or the test stops as an error"),
    ("shot", "shot \"${1:name}\"", "a screenshot"),
    ("tree", "tree \"${1:name}\"", "the tree, saved"),
    ("menus", "menus \"${1:name}\"", "the menus, saved"),
    ("compare", "compare \"${1:name}\" of ${2:selector}", "against a baseline screenshot"),
    ("check accessibility", "check accessibility", "fails on what slate doctor accessibility finds"),
    ("record", "record \"${1:name}\" as ${2|gif,mp4|}", "start a recording"),
    ("stop record", "stop record \"${1:name}\"", "end a recording"),
    ("settle", "settle ${1|off,on|}", "whether each step that acts waits for idle after it, for the rest of the test"),
    ("let", "let ${1:name} = ${2:value}", "a variable"),
    ("log", "log ${1:value}", "a value into the report"),
    ("save", "save ${1:value} to \"${2:name}.json\"", "a value into a file of the run folder (.json, .csv, .txt)"),
    ("for", "for ${1:item} in ${2:list} {\n\t$0\n}", "a loop"),
    ("retry", "retry ${1:2} times {\n\t$0\n}", "lines tried again when they fail"),
    ("timeout", "timeout ${1:5s} {\n\t$0\n}", "lines that must finish in time"),
    ("on error", "on error {\n\t$0\n}", "lines run when the test fails"),
    ("return", "return ${1:value}", "end the function, giving a value"),
    ("precondition", "precondition {\n\tcheck {\n\t\t$1\n\t}\n\tsetup {\n\t\t$0\n\t}\n}", "set up what a check needs"),
    ("if", "if ${1:condition} {\n\t$0\n}", "lines played when a check or condition holds"),
    ("in window", "in window \"${1:title}\" {\n\t$0\n}", "lines played in another of the app's windows"),
    ("if else", "if ${1:condition} {\n\t$2\n} else {\n\t$0\n}", "one set of lines or the other"),
];

/// Value functions a line's expression can call.
const VALUES: &[(&str, &str, &str)] = &[
    ("count", "count(${1:selector})", "how many nodes a selector finds"),
    ("text", "text(${1:selector})", "a node's text"),
    ("number", "number(${1:selector})", "a node's text as a number"),
    ("node", "node(${1:selector})", "a node, to read its properties"),
    ("null", "null", "no value, as JSON has it"),
    ("now", "now", "the date-time the test began; now + 3d, now - 2h"),
    ("uuid", "uuid", "a random id, from the run's seed"),
    ("date", "date \"${1:2026-01-05}\"", "a date-time read from text"),
    ("random email", "random email", "a made-up email address, from the run's seed"),
    ("random name", "random name", "a made-up name, from the run's seed"),
    ("random text", "random text ${1:12}", "made-up words of this many characters"),
    ("random digits", "random digits ${1:6}", "this many random digits, as text"),
    (
        "shell json",
        "shell json \"${1:command}\"",
        "a command's output as JSON; then env { NAME: value }, input value, timeout 2m",
    ),
    ("shell csv", "shell csv \"${1:command}\"", "a command's output as records from its CSV header"),
    ("shell text", "shell text \"${1:command}\"", "a command's output as text"),
    ("file json", "file json \"${1:path}\"", "a file beside the test, read as JSON"),
    ("file csv", "file csv \"${1:path}\"", "a file beside the test, as records from its CSV header"),
    ("file text", "file text \"${1:path}\"", "a file beside the test, as text"),
    ("env", "env(\"${1:NAME}\")", "a variable of the run's environment; env(\"NAME\", default) when it may be missing"),
    ("shell result", "shell result \"${1:command}\"", "{ code, stdout, stderr }; a failing exit isn't an error"),
    (
        "http get",
        "http get \"${1:https://}\"",
        "{ status, headers, body }; then headers { Name: value }, body value, timeout 30s",
    ),
    ("http post", "http post \"${1:https://}\" body ${2:value}", "sends a record or list as JSON, text as it is"),
    ("http put", "http put \"${1:https://}\" body ${2:value}", "sends a record or list as JSON, text as it is"),
    ("http patch", "http patch \"${1:https://}\" body ${2:value}", "sends a record or list as JSON, text as it is"),
    ("http delete", "http delete \"${1:https://}\"", "{ status, headers, body }; a non-2xx status isn't an error"),
];

/// Roles most apps have, beside those in the running app's tree.
const ROLES: &[&str] = &[
    "button",
    "checkbox",
    "switch",
    "slider",
    "textinput",
    "textfield",
    "label",
    "statictext",
    "heading",
    "link",
    "image",
    "row",
    "cell",
    "list",
    "table",
    "menu",
    "menuitem",
    "tab",
    "toolbar",
    "group",
    "window",
    "dialog",
    "combobox",
    "popupbutton",
    "radiobutton",
    "scrollarea",
];
const PICKS: &[&str] = &["first", "last", "nth", "nth-last", "odd", "even", "in", "parent of"];
const PSEUDO: &[&str] = &["has", "not", "is", "parent-is"];
const PROPS: &[&str] = &[
    "role", "mac_role", "id", "label", "value", "view", "source", "enabled", "focused", "checked", "selected",
    "expanded", "hidden", "clipped", "actions", "x", "y", "width", "height",
];

/// The completions at `byte` of line `line` (from 0).
pub fn complete(source: &str, line: usize, byte: usize, tree: Option<&Tree>) -> Vec<CompletionItem> {
    let Some(text) = source.lines().nth(line).or((line == source.lines().count()).then_some("")) else {
        return Vec::new();
    };
    let before = &text[..byte.min(text.len())];
    if text::code_end(before) < before.len() || quoted(before) {
        return Vec::new();
    }
    let outline = Outline::read(source);
    // The word being typed, and what's just before it.
    let word_start = before.rfind(|c: char| !(c.is_alphanumeric() || "_-.".contains(c))).map_or(0, |at| at + 1);
    let lead = before[..word_start].chars().next_back();
    match lead {
        Some('#') => return ids(tree),
        Some('[') => return words(PROPS, CompletionItemKind::PROPERTY, "a property"),
        Some(':') => {
            return snippets(
                PSEUDO.iter().map(|word| (*word, format!("{word}(${{1}})"), "a filter")),
                CompletionItemKind::KEYWORD,
            );
        }
        _ => {}
    }
    let typed = &before[word_start..];
    if let Some((screen, _)) = typed.rsplit_once('.') {
        if let Some(fields) = node_fields(source, &before[..word_start], screen) {
            return fields;
        }
        // A screen's fields.
        let prefix = format!("{screen}.");
        return outline
            .all()
            .into_iter()
            .filter(|symbol| symbol.kind == Kind::Field && symbol.path.starts_with(&prefix))
            .map(|symbol| CompletionItem {
                label: symbol.path[prefix.len()..].to_owned(),
                kind: Some(CompletionItemKind::FIELD),
                detail: symbol.selector.clone(),
                ..Default::default()
            })
            .collect();
    }
    // After a `|` the next word is a stage.
    let lead_text = before[..word_start].trim_end();
    if lead_text.ends_with('|') && !lead_text.ends_with("||") {
        return snippets(
            stages::STAGES.iter().map(|(label, body, about)| (*label, body.to_string(), *about)),
            CompletionItemKind::FUNCTION,
        );
    }
    let first = before[..word_start].trim().is_empty();
    let block = outline.block_at(line).map(|symbol| symbol.kind);
    match (first, block) {
        (true, None) => snippets(
            TOP.iter().map(|(label, body, about)| (*label, body.to_string(), *about)),
            CompletionItemKind::KEYWORD,
        ),
        (true, Some(Kind::App)) => snippets(
            APP.iter().map(|(label, body, about)| (*label, body.to_string(), *about)),
            CompletionItemKind::KEYWORD,
        ),
        (true, Some(Kind::Screen | Kind::Field)) => Vec::new(),
        (true, Some(Kind::Test | Kind::Function | Kind::Alias)) => {
            let mut found = snippets(
                STEPS.iter().map(|(label, body, about)| (*label, body.to_string(), *about)),
                CompletionItemKind::KEYWORD,
            );
            found.extend(functions(&outline));
            found
        }
        (false, _) => {
            let mut found = selector_parts(&outline, tree);
            found.extend(snippets(
                VALUES.iter().map(|(label, body, about)| (*label, body.to_string(), *about)),
                CompletionItemKind::FUNCTION,
            ));
            // After a check's node, what's drawn in it.
            let check = ["expect ", "wait for ", "if "].iter().any(|word| before.trim_start().starts_with(word));
            if check {
                found.extend(snippets(
                    std::iter::once((
                        "shows",
                        "shows \"${1:text}\"".to_owned(),
                        "the text drawn in the node, read from the screen",
                    )),
                    CompletionItemKind::KEYWORD,
                ));
            }
            found
        }
    }
}

/// The names a `${…}` can take at `byte` of line `line` (from 0): the
/// file's variables and its run variables. None when `byte` isn't at a
/// name's start in one.
pub fn hole(source: &str, line: usize, byte: usize, run: &[RunVar], kept: &[Kept]) -> Option<Vec<CompletionItem>> {
    let text = source.lines().nth(line)?;
    let hole = vars::hole_at(text, byte)?;
    let typed = text.get(hole.inner()..byte)?;
    if !typed.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let kept_items = kept.iter().map(|kept| CompletionItem {
        label: kept.name.clone(),
        kind: Some(CompletionItemKind::VARIABLE),
        detail: Some(format!("set in {}", kept.by)),
        ..Default::default()
    });
    let values = find::variables(source, &Outline::read(source))
        .into_iter()
        .filter(|name| !kept.iter().any(|kept| kept.name == *name))
        .map(|name| CompletionItem {
            label: name,
            kind: Some(CompletionItemKind::VARIABLE),
            detail: Some("a value, filled in as the line plays".into()),
            ..Default::default()
        });
    let run = run.iter().map(|var| CompletionItem {
        label: var.name.clone(),
        kind: Some(CompletionItemKind::CONSTANT),
        detail: Some(format!("run variable: {}", var.about)),
        ..Default::default()
    });
    Some(kept_items.chain(values).chain(run).collect())
}

/// Whether `before` ends inside quotes.
fn quoted(before: &str) -> bool {
    let (mut inside, mut escaped) = (false, false);
    for c in before.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if inside => escaped = true,
            '"' => inside = !inside,
            _ => {}
        }
    }
    inside
}

fn snippets<'a>(
    items: impl Iterator<Item = (&'a str, String, &'a str)>,
    kind: CompletionItemKind,
) -> Vec<CompletionItem> {
    items
        .map(|(label, body, about)| CompletionItem {
            label: label.to_owned(),
            kind: Some(kind),
            detail: Some(about.to_owned()),
            insert_text: Some(body),
            insert_text_format: Some(InsertTextFormat::SNIPPET),
            ..Default::default()
        })
        .collect()
}

fn words(words: &[&str], kind: CompletionItemKind, about: &str) -> Vec<CompletionItem> {
    words
        .iter()
        .map(|word| CompletionItem {
            label: (*word).to_owned(),
            kind: Some(kind),
            detail: Some(about.to_owned()),
            ..Default::default()
        })
        .collect()
}

/// A node's fields after `path.`, when `path` reads a node: a `let` of
/// `node(…)`, or `node(…)` itself just before (`lead` ends with it), with
/// `.frame` or `.center` after it for theirs.
fn node_fields(source: &str, lead: &str, path: &str) -> Option<Vec<CompletionItem>> {
    let mut parts = path.split('.');
    let root = parts.next()?;
    let node = if root.is_empty() { ends_in_node_call(lead) } else { node_let(source, root) };
    if !node {
        return None;
    }
    let inner = |names: &[&str], of: &str| words(names, CompletionItemKind::FIELD, &format!("a number of its {of}"));
    match (parts.next(), parts.next()) {
        (None, _) => Some(
            stages::NODE_FIELDS
                .iter()
                .map(|(name, about)| CompletionItem {
                    label: (*name).to_owned(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: Some((*about).to_owned()),
                    ..Default::default()
                })
                .collect(),
        ),
        (Some("frame"), None) => Some(inner(stages::FRAME_FIELDS, "frame")),
        (Some("center"), None) => Some(inner(stages::CENTER_FIELDS, "center")),
        _ => None,
    }
}

/// Whether a line of `source` sets `name` to `node(…)`.
fn node_let(source: &str, name: &str) -> bool {
    source.lines().any(|line| {
        let (_, code) = text::code(line);
        code.trim_start()
            .strip_prefix("let ")
            .and_then(|rest| rest.trim_start().strip_prefix(name))
            .and_then(|rest| rest.trim_start().strip_prefix('='))
            .is_some_and(|value| value.trim_start().starts_with("node("))
    })
}

/// Whether `lead` ends with a whole `node(…)` call.
fn ends_in_node_call(lead: &str) -> bool {
    let Some(inside) = lead.strip_suffix(')') else { return false };
    let mut depth = 0usize;
    for (at, c) in inside.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' if depth > 0 => depth -= 1,
            '(' => {
                let name = &inside[..at];
                let start = name.rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |at| at + 1);
                return &name[start..] == "node";
            }
            _ => {}
        }
    }
    false
}

/// Calls to the file's functions, their parameters to fill in.
fn functions(outline: &Outline) -> Vec<CompletionItem> {
    outline
        .all()
        .into_iter()
        .filter(|symbol| symbol.kind == Kind::Function)
        .map(|symbol| {
            let params: Vec<String> =
                symbol.params.iter().enumerate().map(|(index, param)| format!("${{{}:{param}}}", index + 1)).collect();
            CompletionItem {
                label: symbol.name.clone(),
                kind: Some(CompletionItemKind::FUNCTION),
                detail: Some(format!("fn {}{}", symbol.name, symbol.detail)),
                insert_text: Some(format!("{}({})", symbol.name, params.join(", "))),
                insert_text_format: Some(InsertTextFormat::SNIPPET),
                ..Default::default()
            }
        })
        .collect()
}

/// Roles, picks, and the file's screens, fields and aliases.
fn selector_parts(outline: &Outline, tree: Option<&Tree>) -> Vec<CompletionItem> {
    let mut roles: Vec<String> = ROLES.iter().map(|role| (*role).to_owned()).collect();
    if let Some(tree) = tree {
        walk(&tree.nodes, &mut |node| {
            let role: String = node.role.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
            if !role.is_empty() && !roles.contains(&role) {
                roles.push(role);
            }
        });
    }
    let mut found: Vec<CompletionItem> = roles
        .into_iter()
        .map(|role| CompletionItem {
            label: role,
            kind: Some(CompletionItemKind::CLASS),
            detail: Some("a role".into()),
            ..Default::default()
        })
        .collect();
    found.extend(words(PICKS, CompletionItemKind::KEYWORD, "a selector's word"));
    for symbol in outline.all() {
        let kind = match symbol.kind {
            Kind::Screen => CompletionItemKind::MODULE,
            Kind::Field => CompletionItemKind::FIELD,
            Kind::Alias => CompletionItemKind::VARIABLE,
            _ => continue,
        };
        found.push(CompletionItem {
            label: symbol.path.clone(),
            kind: Some(kind),
            detail: symbol.selector.clone(),
            ..Default::default()
        });
    }
    found
}

/// The ids in the running app, each with its node.
fn ids(tree: Option<&Tree>) -> Vec<CompletionItem> {
    let mut found: Vec<CompletionItem> = Vec::new();
    if let Some(tree) = tree {
        walk(&tree.nodes, &mut |node| {
            if let Some(id) = &node.id
                && !found.iter().any(|item| &item.label == id)
            {
                found.push(CompletionItem {
                    label: id.clone(),
                    kind: Some(CompletionItemKind::CONSTANT),
                    detail: Some(node.describe()),
                    ..Default::default()
                });
            }
        });
    }
    found
}

fn walk<'a>(nodes: &'a [Node], each: &mut impl FnMut(&'a Node)) {
    for node in nodes {
        each(node);
        walk(&node.children, each);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "app hello {\n  \n}\nscreen inbox = #inbox {\n  compose = button \"Compose\"\n}\nfn send(who, subject = \"Hi\") {\n  \n}\ntest \"t\" {\n  \n  tap \n  tap inbox.\n  tap row[\n  tap #\n  type \"in\n}\n\n";

    fn labels(line: usize, tree: Option<&Tree>) -> Vec<String> {
        let text = FILE.lines().nth(line).unwrap_or_default();
        complete(FILE, line, text.len(), tree).into_iter().map(|item| item.label).collect()
    }

    #[test]
    fn a_line_starts_with_what_its_block_holds() {
        assert!(labels(1, None).contains(&"run".to_owned()));
        for setting in slate::look::Key::ALL {
            assert!(labels(1, None).contains(&setting.name().to_owned()), "{}", setting.name());
        }
        assert!(labels(7, None).contains(&"click".to_owned()));
        assert!(labels(10, None).contains(&"wait for".to_owned()));
        assert!(labels(10, None).contains(&"wait for idle".to_owned()));
        for step in ["press and hold", "move to", "release"] {
            assert!(labels(10, None).contains(&step.to_owned()), "{step}");
        }
        for window in ["in window", "wait for window", "wait for window to close", "close window"] {
            assert!(labels(10, None).contains(&window.to_owned()), "{window}");
        }
        assert!(labels(10, None).contains(&"if".to_owned()) && labels(7, None).contains(&"if else".to_owned()));
        assert!(labels(10, None).contains(&"send".to_owned()));
        assert_eq!(labels(17, None), ["test", "test for", "app", "fn", "screen", "alias", "import"]);
    }

    #[test]
    fn a_function_call_fills_in_its_parameters() {
        let items = complete(FILE, 10, 2, None);
        let send = items.iter().find(|item| item.label == "send").unwrap();
        assert_eq!(send.insert_text.as_deref(), Some("send(${1:who}, ${2:subject})"));
    }

    #[test]
    fn selectors_parts_and_names_follow_a_step() {
        let found = labels(11, None);
        assert!(found.contains(&"button".to_owned()) && found.contains(&"inbox.compose".to_owned()), "{found:?}");
        assert!(found.contains(&"count".to_owned()) && found.contains(&"first".to_owned()), "{found:?}");
        assert_eq!(labels(12, None), ["compose"]);
        assert!(labels(13, None).contains(&"label".to_owned()));
        assert!(labels(15, None).is_empty());
    }

    #[test]
    fn a_check_offers_shows_after_its_node() {
        let source = "test \"t\" {\n  expect #badge s\n  tap #badge s\n}\n";
        let at = |line: usize| complete(source, line, source.lines().nth(line).unwrap().len(), None);
        let shows = at(1).into_iter().find(|item| item.label == "shows").unwrap();
        assert_eq!(shows.insert_text.as_deref(), Some("shows \"${1:text}\""));
        assert!(!at(2).iter().any(|item| item.label == "shows"));
    }

    #[test]
    fn log_save_file_and_env_are_offered() {
        let labels = |source: &str, line: usize, byte: usize| {
            complete(source, line, byte, None).into_iter().map(|item| item.label).collect::<Vec<_>>()
        };
        let lines = labels("test \"t\" {\n  \n}\n", 1, 2);
        assert!(lines.contains(&"log".to_owned()) && lines.contains(&"save".to_owned()), "{lines:?}");
        let source = "test \"t\" {\n  let u = f\n}\n";
        let values = labels(source, 1, source.lines().nth(1).unwrap().len());
        assert!(values.contains(&"file json".to_owned()) && values.contains(&"env".to_owned()), "{values:?}");
    }

    #[test]
    fn a_hole_takes_the_before_all_values_first() {
        let file = "before all {\n  let id = 1\n}\ntest \"t\" {\n  let n = 2\n  tap #row-${}\n}\n";
        let kept = vars::kept(file, Some("before all {\n  let token = \"t\"\n}\n"));
        let items = hole(file, 5, file.lines().nth(5).unwrap().find('}').unwrap(), &[], &kept).unwrap();
        let said: Vec<String> =
            items.iter().map(|item| format!("{}: {}", item.label, item.detail.as_deref().unwrap_or(""))).collect();
        assert_eq!(
            said,
            [
                "token: set in global.slate's before all block (line 1)",
                "id: set in the before all block (line 1)",
                "n: a value, filled in as the line plays",
            ]
        );
    }

    #[test]
    fn a_hole_takes_the_file_s_values_and_run_variables() {
        let file = "fn greet(who) {\n  type \"hi ${w\"\n}\ntest \"t\" {\n  for row in [1] {\n    tap #row-${}\n  }\n  type \"${row.x}\"\n}\n";
        let run = [RunVar { name: "user".into(), about: "Who".into() }];
        let at = |line: usize, part: &str| file.lines().nth(line).unwrap().find(part).unwrap();
        let labels = |line: usize, byte: usize| {
            hole(file, line, byte, &run, &[]).map(|items| items.into_iter().map(|item| item.label).collect::<Vec<_>>())
        };
        let all = Some(vec!["row".to_owned(), "who".to_owned(), "user".to_owned()]);
        assert_eq!(labels(1, at(1, "w\"") + 1), all, "in quotes, the name begun");
        assert_eq!(labels(5, at(5, "}")), all, "in a selector");
        assert_eq!(labels(7, at(7, "x}")), None, "a field isn't a name");
        assert_eq!(labels(7, at(7, "type")), None);
        let item = hole(file, 5, at(5, "}"), &run, &[]).unwrap().pop().unwrap();
        assert_eq!(item.detail.as_deref(), Some("run variable: Who"));
    }

    #[test]
    fn a_data_driven_tests_name_and_lines_take_its_row() {
        let file = "test \"as ${}\" for user in [1] {\n  type \"${}\"\n}\n";
        let labels = |line: usize| {
            let byte = file.lines().nth(line).unwrap().find("${").unwrap() + 2;
            hole(file, line, byte, &[], &[]).map(|items| items.into_iter().map(|item| item.label).collect::<Vec<_>>())
        };
        assert_eq!(labels(0), Some(vec!["user".to_owned()]));
        assert_eq!(labels(1), Some(vec!["user".to_owned()]));
        let snippet = TOP.iter().find(|(label, ..)| *label == "test for").unwrap().1;
        assert!(snippet.contains(r"\${${2:row}") && snippet.contains("for ${2:row} in"), "{snippet}");
    }

    #[test]
    fn ids_come_from_the_running_app() {
        let tree: Tree = serde_json::from_value(serde_json::json!({"nodes": [{
            "role": "Button", "id": "send", "label": "Send", "frame": {"x": 0, "y": 0, "width": 1, "height": 1},
            "enabled": true, "focused": false
        }]}))
        .unwrap();
        assert_eq!(labels(14, Some(&tree)), ["send"]);
        assert!(labels(14, None).is_empty());
    }

    #[test]
    fn a_node_value_offers_its_fields() {
        let source =
            "screen panel = #panel {\n  close = button\n}\ntest \"t\" {\n  let slider = node(#volume)\n  \n}\n";
        let labels = |typed: &str| {
            let lines: Vec<&str> = source.lines().collect();
            let mut changed = lines.clone();
            changed[5] = typed;
            complete(&changed.join("\n"), 5, typed.len(), None).into_iter().map(|item| item.label).collect::<Vec<_>>()
        };
        let fields = labels("  expect slider.");
        for field in ["frame", "center", "x", "y", "width", "height", "label", "enabled", "text"] {
            assert!(fields.contains(&field.to_owned()), "{field} in {fields:?}");
        }
        assert_eq!(labels("  expect slider.wi"), fields, "a field begun");
        assert_eq!(labels("  expect node(#a [label=\"x\"]).").len(), fields.len());
        assert_eq!(labels("  let w = slider.frame."), ["x", "y", "width", "height"]);
        assert_eq!(labels("  let c = node(#a).center."), ["x", "y"]);
        assert!(labels("  let z = slider.width.").is_empty());
        assert!(labels("  expect other.").is_empty(), "not a node");
        assert!(labels("  expect count(#a).").is_empty(), "not a node");
        assert_eq!(labels("  tap panel."), ["close"], "a screen's fields still");
    }

    #[test]
    fn a_pipe_is_followed_by_stages() {
        let source = "test \"t\" {\n  let n = users | \n  let m = a || b\n}\n";
        let found: Vec<String> = complete(source, 1, source.lines().nth(1).unwrap().len(), None)
            .into_iter()
            .map(|item| item.label)
            .collect();
        for stage in ["filter", "keys", "join", "flatten", "round", "format"] {
            assert!(found.contains(&stage.to_owned()), "{stage} in {found:?}");
        }
        assert!(!found.contains(&"button".to_owned()), "{found:?}");
        assert!(labels(11, None).contains(&"null".to_owned()));
    }
}
