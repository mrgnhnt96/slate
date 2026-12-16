//! What hovering shows: for a selector, how many nodes it finds in the
//! running app; for a name, what it stands for.

use std::time::Duration;

use slate::select::Selector;
use slate::tree::Tree;

use crate::app::App;
use crate::find;
use crate::scan::{Kind, Outline, Symbol};
use crate::stages;
use crate::text;
use crate::vars::{self, Kept, RunVar};

/// How old a tree hovering may count in.
const AGE: Duration = Duration::from_millis(1500);
/// How many of the nodes found a hover lists.
const LISTED: usize = 5;

/// Markdown for hovering at `byte` of line `line` (from 0), and the bytes
/// of that line it's about.
pub fn hover(source: &str, line: usize, byte: usize, app: &mut App) -> Option<(String, (usize, usize))> {
    let text = source.lines().nth(line)?;
    let outline = Outline::read(source);
    // A definition's own line is about what it defines.
    let defined = outline.all().into_iter().find(|symbol| {
        symbol.line == line
            && matches!(symbol.kind, Kind::Screen | Kind::Field | Kind::Alias)
            && byte >= symbol.name_range.0
    });
    if let Some(symbol) = defined {
        let end = text::code_end(text);
        return Some((about(symbol, app), (symbol.name_range.0, text[..end].trim_end().len())));
    }
    if byte < text::code_end(text)
        && let Some((start, end)) = text::name_at(text, byte)
        && let Some(symbol) = outline.named(&text[start..end])
    {
        return Some((about(symbol, app), (start, end)));
    }
    if byte < text::code_end(text)
        && let Some(said) = value_word(text, byte)
    {
        return Some(said);
    }
    let vars = find::variables(source, &outline);
    let found = find::selector_at(text, byte, &outline.selectors(), &vars)?;
    let mut said = format!("```slate\n{}\n```\n\n", found.selector);
    said.push_str(&count(&found.selector, app));
    Some((said, (found.start, found.end)))
}

/// What hovering a pipeline's stage, `null` or `??` shows, and its bytes.
fn value_word(text: &str, byte: usize) -> Option<(String, (usize, usize))> {
    let code = &text[..text::code_end(text)];
    if let Some(at) = code.find("??").filter(|at| (*at..*at + 2).contains(&byte)) {
        return Some((stages::COALESCE.to_owned(), (at, at + 2)));
    }
    let (start, end) = text::name_at(text, byte)?;
    let word = &text[start..end];
    if word == "null" {
        return Some((stages::NULL.to_owned(), (start, end)));
    }
    let after = code[end..].trim_start();
    if word == "shell" && ["json", "csv", "text", "result"].iter().any(|format| after.starts_with(format)) {
        return Some((stages::SHELL.to_owned(), (start, end)));
    }
    if word == "file" && ["json", "csv", "text"].iter().any(|format| after.starts_with(format)) {
        return Some((stages::FILE.to_owned(), (start, end)));
    }
    if word == "env" && after.starts_with('(') {
        return Some((stages::ENV.to_owned(), (start, end)));
    }
    if word == "node" && after.starts_with('(') {
        return Some((stages::NODE.to_owned(), (start, end)));
    }
    if word == "for" && text.trim_start().starts_with("test ") && text[..start].matches('"').count() >= 2 {
        return Some((stages::ROWS.to_owned(), (start, end)));
    }
    if matches!(word, "log" | "save") && text[..start].trim().is_empty() {
        return Some(((if word == "log" { stages::LOG } else { stages::SAVE }).to_owned(), (start, end)));
    }
    if word == "shows" && after.starts_with('"') {
        return Some((stages::SHOWS.to_owned(), (start, end)));
    }
    if word == "http" && ["get", "post", "put", "patch", "delete"].iter().any(|method| after.starts_with(method)) {
        return Some((stages::HTTP.to_owned(), (start, end)));
    }
    // A stage is the word right after a `|`.
    let before = text[..start].trim_end();
    (before.ends_with('|') && !before.ends_with("||"))
        .then(|| stages::stage_about(word).map(|said| (said, (start, end))))?
}

/// Markdown for hovering on a `${…}` at `byte` of line `line` (from 0): the
/// run variable it names, or the test's value it's filled with, and the
/// bytes of the `${…}`.
pub fn hole(source: &str, line: usize, byte: usize, run: &[RunVar], kept: &[Kept]) -> Option<(String, (usize, usize))> {
    let text = source.lines().nth(line)?;
    let hole = vars::hole_at(text, byte).filter(|hole| byte < hole.end)?;
    let written = &text[hole.start..hole.end];
    let root = hole.root();
    let outline = Outline::read(source);
    let values = find::variables(source, &outline);
    let kept = kept.iter().find(|kept| kept.name == root);
    // A data-driven test's name: each row's test is named with its value.
    let row = outline
        .symbols
        .iter()
        .find(|symbol| symbol.kind == Kind::Test && symbol.line == line && symbol.params.iter().any(|var| var == root));
    let said = match run.iter().find(|var| var.name == root) {
        _ if row.is_some() => format!(
            "**row value** `{written}`\n\nEach row of the test's data is a test of its own, named with this filled in \
             from the row's `{root}`, anything but letters, digits, `-`, `_`, `.` and spaces made `-`. `-t` finds a \
             row by that name, or all of them by the name as written."
        ),
        // A variable of the same name is a problem the file is told about.
        Some(var) if !values.contains(root) && kept.is_none() => format!(
            "**run variable** `{root}`: {}\n\nFilled in from `--var`, slate.toml or the environment before the file is read.",
            var.about
        ),
        _ => {
            let from = match kept {
                Some(kept) => format!("`{root}`, set in {} once on each app before its tests, which read it", kept.by),
                None => format!("`{root}`"),
            };
            format!(
                "**value** `{written}`\n\nFilled in as the line plays, from {from}: in text as it is, in a selector's \
                 quotes escaped, in a shell command quoted for sh, in a URL's path and query percent-encoded, and in a \
                 shot's, tree's or recording's name with anything but letters, digits, `-`, `_`, `.` and spaces made `-`."
            )
        }
    };
    Some((said, (hole.start, hole.end)))
}

/// What a name stands for.
fn about(symbol: &Symbol, app: &mut App) -> String {
    let kind = match symbol.kind {
        Kind::Function => "function",
        Kind::Screen => "screen",
        Kind::Field => "field",
        Kind::Alias => "alias",
        Kind::Test => "test",
        Kind::App => "app",
    };
    let mut said = format!("**{kind}** `{}`", symbol.path);
    if symbol.kind == Kind::Function {
        said.push_str(&symbol.detail);
        return said;
    }
    match &symbol.selector {
        Some(selector) => {
            said.push_str(&format!("\n\n```slate\n{selector}\n```\n\n"));
            match Selector::parse(selector) {
                Ok(selector) => said.push_str(&count(&selector, app)),
                Err(error) => said.push_str(&format!("Doesn't read as a selector: {error}")),
            }
        }
        None => said.push_str(&format!("\n\n`{}` doesn't read as a selector.", symbol.detail)),
    }
    said
}

/// How many nodes `selector` finds in the app, and the first few.
fn count(selector: &Selector, app: &mut App) -> String {
    let connection = app.connection().to_owned();
    match app.tree(AGE) {
        Ok(tree) => found(selector, tree, &connection),
        Err(problem) => format!(
            "Couldn't read the app `{connection}`: {problem}.\n\nConnect one with `slate connect`, or pick another \
             with the `slate.connection` setting."
        ),
    }
}

fn found(selector: &Selector, tree: &Tree, connection: &str) -> String {
    let nodes = selector.select(tree);
    let mut said = match nodes.len() {
        0 => format!("**No nodes** match in `{connection}`."),
        1 => format!("**1 node** matches in `{connection}`:\n"),
        n => format!("**{n} nodes** match in `{connection}`:\n"),
    };
    for node in nodes.iter().take(LISTED) {
        said.push_str(&format!("\n- `{}`", node.describe().replace('`', "'")));
    }
    if nodes.len() > LISTED {
        said.push_str(&format!("\n- and {} more", nodes.len() - LISTED));
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Source;

    fn app() -> App {
        let tree = serde_json::from_value(serde_json::json!({"nodes": [{
            "role": "Window", "frame": {"x": 0, "y": 0, "width": 800, "height": 600}, "enabled": true, "focused": false,
            "children": [
                {"role": "Group", "id": "inbox", "frame": {"x": 0, "y": 0, "width": 800, "height": 400}, "enabled": true,
                 "focused": false, "children": [
                    {"role": "Button", "label": "Compose", "frame": {"x": 0, "y": 0, "width": 60, "height": 40},
                     "enabled": true, "focused": false},
                    {"role": "Row", "label": "a", "frame": {"x": 0, "y": 40, "width": 60, "height": 40}, "enabled": true, "focused": false},
                    {"role": "Row", "label": "b", "frame": {"x": 0, "y": 80, "width": 60, "height": 40}, "enabled": true, "focused": false}
                ]}
            ]
        }]}))
        .unwrap();
        App::new(Source::Fixed(tree))
    }

    const FILE: &str = "screen inbox = #inbox {\n  compose = button \"Compose\"\n}\nfn send(who) {\n  tap inbox.compose\n}\ntest \"t\" {\n  expect count(row in #inbox) == 2\n  send(\"ann\")\n  tap #gone\n}\n";

    fn hovered(line: usize, at: &str) -> (String, String) {
        let text = FILE.lines().nth(line).unwrap();
        let byte = text.find(at).unwrap();
        let (said, (start, end)) = hover(FILE, line, byte, &mut app()).unwrap();
        (said, text[start..end].to_owned())
    }

    #[test]
    fn a_selector_says_how_many_nodes_it_finds() {
        let (said, over) = hovered(7, "row");
        assert_eq!(over, "row in #inbox");
        assert!(said.contains("**2 nodes** match in `test`"), "{said}");
        let (said, _) = hovered(9, "gone");
        assert!(said.contains("**No nodes**"), "{said}");
    }

    #[test]
    fn a_name_says_what_it_stands_for() {
        let (said, over) = hovered(4, "compose");
        assert_eq!(over, "inbox.compose");
        assert!(said.starts_with("**field** `inbox.compose`"), "{said}");
        assert!(said.contains("**1 node** matches"), "{said}");
        let (said, over) = hovered(8, "send");
        assert_eq!((said.as_str(), over.as_str()), ("**function** `send`(who)", "send"));
        let (said, _) = hovered(1, "button");
        assert!(said.contains(r#"button "Compose" in #inbox"#), "{said}");
    }

    #[test]
    fn an_app_out_of_reach_says_how_to_reach_one() {
        let mut app = App::new(Source::Slate { slate: "/nonexistent/slate".into(), connection: "phone".into() });
        let (said, _) = hover(FILE, 9, FILE.lines().nth(9).unwrap().find("gone").unwrap(), &mut app).unwrap();
        assert!(said.contains("Couldn't read the app `phone`") && said.contains("slate connect"), "{said}");
    }

    #[test]
    fn stages_null_and_coalesce_say_what_they_do() {
        let source = "test \"t\" {\n  let n = users | join \", \" ?? null\n}\n";
        let at = |word: &str| source.lines().nth(1).unwrap().find(word).unwrap();
        let (said, range) = hover(source, 1, at("join"), &mut app()).unwrap();
        assert!(said.starts_with("**| join**"), "{said}");
        assert_eq!(&source.lines().nth(1).unwrap()[range.0..range.1], "join");
        assert!(hover(source, 1, at("??"), &mut app()).unwrap().0.contains("missing field"));
        assert!(hover(source, 1, at("null"), &mut app()).unwrap().0.contains("no value"));
        let source = "test \"t\" {\n  let due = now + 3d | format \"yyyy-MM-dd\"\n}\n";
        let at = source.lines().nth(1).unwrap().find("format").unwrap();
        let (said, range) = hover(source, 1, at, &mut app()).unwrap();
        assert!(said.starts_with("**| format**") && said.contains("date-time"), "{said}");
        assert_eq!(range, (at, at + "format".len()));
        let source = "test \"t\" {\n  let r = http post \"https://api.test\" body {a: 1}\n}\n";
        let (said, range) = hover(source, 1, 12, &mut app()).unwrap();
        assert!(said.starts_with("**http get|post"), "{said}");
        assert_eq!(&source.lines().nth(1).unwrap()[range.0..range.1], "http");
    }

    #[test]
    fn shows_says_it_reads_the_screen() {
        let source = "test \"t\" {\n  expect #badge shows \"3\"\n}\n";
        let at = source.lines().nth(1).unwrap().find("shows").unwrap();
        let (said, range) = hover(source, 1, at + 2, &mut app()).unwrap();
        assert!(said.starts_with("**node shows \"text\"**") && said.contains("Vision"), "{said}");
        assert_eq!(range, (at, at + "shows".len()));
    }

    #[test]
    fn files_env_log_and_save_say_what_they_do() {
        let source = "test \"t\" {\n  let u = file json \"u.json\"\n  let h = env(\"HOME\", \"x\")\n  log u\n  save u to \"u.json\"\n}\n";
        let said = |line: usize, word: &str| {
            let at = source.lines().nth(line).unwrap().find(word).unwrap();
            hover(source, line, at, &mut app()).unwrap().0
        };
        assert!(said(1, "file").starts_with("**file json"), "file");
        assert!(said(2, "env").contains("run's environment"), "env");
        assert!(said(3, "log").starts_with("**log value**"), "log");
        assert!(said(4, "save").starts_with("**save value"), "save");
    }

    #[test]
    fn node_says_what_fields_it_has() {
        let source = "test \"t\" {\n  let slider = node(#volume)\n}\n";
        let line = source.lines().nth(1).unwrap();
        let (said, range) = hover(source, 1, line.find("node").unwrap(), &mut app()).unwrap();
        assert!(said.starts_with("**node(selector)**"), "{said}");
        for field in ["`.frame`", "`.center`", "`.x`", "`.width`", "`.enabled`"] {
            assert!(said.contains(field), "{field} in {said}");
        }
        assert_eq!(&line[range.0..range.1], "node");
    }

    #[test]
    fn a_hole_says_which_before_all_block_set_its_value() {
        let file = "test \"t\" {\n  type \"${token.id}\"\n}\n";
        let kept = vars::kept(file, Some("before all {\n  let token = { id: 1 }\n}\n"));
        // A run variable of the same name is the global file's problem.
        let run = [RunVar { name: "token".into(), about: "Who".into() }];
        let (said, _) = hole(file, 1, file.lines().nth(1).unwrap().find("id").unwrap(), &run, &kept).unwrap();
        assert!(
            said.starts_with(
                "**value** `${token.id}`\n\nFilled in as the line plays, from `token`, set in global.slate's before \
                 all block (line 1) once on each app before its tests, which read it: in text"
            ),
            "{said}"
        );
    }

    #[test]
    fn a_data_driven_test_says_it_is_one_test_per_row() {
        let source =
            "test \"as ${u.name} for ${who}\" @smoke for u in [{ name: \"ann\" }] {\n  type \"${u.name}\"\n}\n";
        let line = source.lines().next().unwrap();
        let at = line.find(" for u").unwrap() + 1;
        assert!(hover(source, 0, at, &mut app()).unwrap().0.starts_with("**test \"name\" for row in value**"));
        // A `for` in the name is the name's.
        assert_eq!(hover(source, 0, line.find("for $").unwrap(), &mut app()), None);
        let run = [RunVar { name: "who".into(), about: "Who".into() }];
        let (said, _) = hole(source, 0, line.find("u.name").unwrap(), &run, &[]).unwrap();
        assert!(said.starts_with("**row value** `${u.name}`") && said.contains("-t"), "{said}");
        let (said, _) = hole(source, 0, line.find("who").unwrap(), &run, &[]).unwrap();
        assert!(said.starts_with("**run variable**"), "{said}");
        let (said, _) = hole(source, 1, source.lines().nth(1).unwrap().find("u.name").unwrap(), &run, &[]).unwrap();
        assert!(said.starts_with("**value** `${u.name}`"), "{said}");
    }

    #[test]
    fn a_hole_says_where_its_value_comes_from() {
        let file = "test \"t\" {\n  let u = { name: \"ann\" }\n  type \"${user} as ${u.name}\" into #row-${port}\n}\n";
        let run = [
            RunVar { name: "user".into(), about: "Who signs in".into() },
            RunVar { name: "port".into(), about: "slate's own: the port".into() },
        ];
        let line = file.lines().nth(2).unwrap();
        let hovered = |at: &str| {
            hole(file, 2, line.find(at).unwrap(), &run, &[])
                .map(|(said, (start, end))| (said, line[start..end].to_owned()))
        };
        let (said, over) = hovered("user").unwrap();
        assert_eq!(over, "${user}");
        assert!(said.starts_with("**run variable** `user`: Who signs in"), "{said}");
        let (said, over) = hovered("name").unwrap();
        assert_eq!(over, "${u.name}");
        assert!(said.starts_with("**value** `${u.name}`") && said.contains("quoted for sh"), "{said}");
        assert!(hovered("port").unwrap().0.contains("slate's own"));
        assert_eq!(hovered(" as"), None, "past its }}");
        assert_eq!(hovered("type"), None);
    }
}
