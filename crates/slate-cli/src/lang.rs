//! `.slate` test files (`slate::test_lang`) read into the run's tests: each
//! `test` block a test, and the `app` block a settings layer above
//! slate.toml. A file's `import "path"` is read from its folder, and the
//! project's global file (`global.slate` beside its slate.toml) is imported
//! by every test file.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use slate::test_lang::{self, Action, Loader, RunVars, Source, Video};

use crate::config::{self, AppFile, File, Layer};
use crate::record::Encoding;
use crate::run::{Expand, Expander, Function, Hook, Item, Line, Test, unexpanded};

/// The extension of a test file.
pub const EXTENSION: &str = "slate";

/// The file beside a project's slate.toml that every test file imports.
pub const GLOBAL_FILE: &str = "global.slate";

/// Whether `path` is a `.slate` test file.
pub fn is_test_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == EXTENSION)
}

/// Reads the `.slate` file at `path`, `text` its text, with the files it
/// imports and the project's global file, each with its `${…}` filled in by
/// `expand` with `path`'s run variables. A problem names the file, line and
/// column, and shows the line: every problem in the file at once.
fn parse(path: &Path, text: &str, expand: Expand) -> Result<test_lang::File, String> {
    let file = path.display().to_string();
    let global = global(path, &mut *expand).map_err(|problem| format!("{file}: {problem}"))?;
    let mut disk = Disk { test: path, expand };
    test_lang::parse_with(&named(path).display().to_string(), text, global, &mut disk).map_err(|errors| {
        errors.iter().map(|error| format!("{file}:{}", error.pointed())).collect::<Vec<_>>().join("\n")
    })
}

/// Reads imported files from disk, each from the folder of the file that
/// imports it, with the run variables of the test file `test`.
struct Disk<'e> {
    test: &'e Path,
    expand: &'e mut dyn Expander,
}

impl Loader for Disk<'_> {
    fn load(&mut self, from: &str, path: &str) -> Result<Source, String> {
        let folder = Path::new(from).parent().unwrap_or(Path::new(""));
        read(self.test, &named(&folder.join(path)), &mut *self.expand)
    }

    fn run_vars(&mut self, _: &str) -> RunVars {
        self.expand.run_vars(self.test)
    }

    fn entries(&mut self, from: &str, folder: &str) -> Vec<String> {
        let folder = named(&Path::new(from).parent().unwrap_or(Path::new("")).join(folder));
        let folder = if folder.as_os_str().is_empty() { Path::new(".") } else { &folder };
        let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
        entries.filter_map(|entry| Some(entry.ok()?.file_name().to_str()?.to_owned())).collect()
    }
}

/// The file at `path` (as [`named`] names it), its `${…}` filled in with
/// the run variables of the test file at `test`.
fn read(test: &Path, path: &Path, expand: &mut dyn Expander) -> Result<Source, String> {
    expand.seen(path);
    let text = std::fs::read_to_string(path).map_err(|error| format!("reading {}: {error}", path.display()))?;
    let text = expand.expand(test, path, &text).map_err(|problem| format!("{}: {problem}", path.display()))?;
    Ok(Source { name: path.display().to_string(), text })
}

/// The global file of the project the file at `path` is in: `global.slate`
/// beside the nearest slate.toml, when there is one and it isn't `path`.
fn global(path: &Path, expand: &mut dyn Expander) -> Result<Option<Source>, String> {
    let Some(project) = std::path::absolute(path).ok().and_then(|path| config::find_project(path.parent()?)) else {
        return Ok(None);
    };
    let global = project.with_file_name(GLOBAL_FILE);
    let same =
        std::fs::canonicalize(&global).ok().is_some_and(|global| std::fs::canonicalize(path).ok() == Some(global));
    if !global.is_file() || same {
        return Ok(None);
    }
    read(path, &named(&global), expand).map(Some)
}

/// What files call the file at `path`: `.` and `..` worked out, and from the
/// current folder when it's in it. One file gets one name.
fn named(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut clean = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part),
        }
    }
    match std::env::current_dir() {
        Ok(current) => clean.strip_prefix(&current).map(Path::to_owned).unwrap_or(clean),
        Err(_) => clean,
    }
}

/// How many functions the `.slate` file at `path` defines, when it's one
/// that reads and has no tests: a file others import. None for any other.
pub fn library(path: &Path) -> Option<usize> {
    let text = std::fs::read_to_string(path).ok()?;
    let parsed = parse(path, &text, &mut unexpanded).ok()?;
    (parsed.tests.is_empty() && parsed.app.is_none())
        .then(|| parsed.functions.iter().filter(|function| function.from.is_none()).count())
}

/// Reads a `.slate` file's text (its `${…}` filled in) as tests: see
/// [`parse`]. `expand` fills in the files it imports.
pub fn tests(path: &Path, text: &str, expand: Expand) -> Result<Vec<Test>, String> {
    let file = path.display().to_string();
    let parsed = parse(path, text, expand)?;
    if parsed.tests.is_empty() {
        return Err(format!("{file}: no tests in it; a test reads test \"name\" {{ with its steps on the lines after"));
    }
    let functions: Arc<BTreeMap<String, Function>> = Arc::new(
        parsed
            .functions
            .into_iter()
            .map(|function| {
                let held = Function {
                    params: function.params,
                    line: function.line,
                    lines: lines(function.lines),
                    from: function.from,
                };
                (function.name, held)
            })
            .collect(),
    );
    let names = Arc::new(parsed.names);
    let hooks: Arc<Vec<Hook>> = Arc::new(
        parsed
            .hooks
            .into_iter()
            .map(|hook| Hook {
                when: hook.when,
                line: hook.line,
                lines: lines(hook.lines),
                from: hook.from,
                global: hook.global,
            })
            .collect(),
    );
    parsed
        .tests
        .into_iter()
        .map(|test| {
            let template = test.rows.is_some().then(|| test.name.clone());
            let mut test = Test {
                template,
                rows: test.rows.map(Arc::new),
                row: None,
                name: test.name,
                tags: test.tags,
                needs: test.needs,
                file: file.clone(),
                path: path.to_owned(),
                lines: lines(test.lines),
                expanded: None,
                functions: functions.clone(),
                names: names.clone(),
                hooks: hooks.clone(),
            };
            // An app slate launches reads its steps as JSON.
            let steps = serde_json::to_string_pretty(&test.steps()).map_err(|error| format!("{file}: {error}"))?;
            test.expanded = Some(steps);
            Ok(test)
        })
        .collect()
}

fn lines(lines: Vec<test_lang::Line>) -> Vec<Line> {
    lines.into_iter().map(|line| Line { item: item(line.action), line: line.line }).collect()
}

fn item(action: Action) -> Item {
    match action {
        Action::Step(step) => Item::Step(step),
        Action::Record { name, format } => Item::Record {
            name,
            encoding: format.map(|format| match format {
                Video::Gif => Encoding::Gif,
                Video::Mp4 => Encoding::Mp4,
            }),
        },
        Action::StopRecord(name) => Item::StopRecord(name),
        Action::Settle(on) => Item::Settle(on),
        Action::Value(eval) => Item::Value(eval),
        Action::Call(call) => Item::Call { name: call.name, args: call.args, code: call.code, bind: call.bind },
        Action::Block(block) => Item::Block { flow: block.flow, code: block.code, lines: lines(block.lines) },
        Action::Return(done) => Item::Return { value: done.value, code: done.code },
        Action::Fill(fill) => Item::Fill { holes: fill.holes, item: Box::new(item(*fill.action)) },
    }
}

/// The app block of the `.slate` file at `path`, as a settings layer: what
/// it says wins over slate.toml, and its `run` path is read from the file's
/// folder. None for any other file, or one without an app block, or one that
/// doesn't read (reading its tests says why).
pub fn app_layer(path: &Path) -> Option<Layer> {
    if !is_test_file(path) {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let app = parse(path, &text, &mut unexpanded).ok()?.app?;
    let (program, args) = app.run.unzip();
    let mut file = AppFile {
        path: program,
        args,
        size: app.size.map(|size| format!("{}x{}", size.width, size.height)),
        port: app.port,
        shown: app.shown,
        reuse: app.reuse,
        env: (!app.env.is_empty()).then(|| app.env.into_iter().collect::<BTreeMap<_, _>>()),
        ..AppFile::default()
    };
    file.set_look(&app.look);
    Some(Layer { path: path.to_owned(), file: File { app: file, ..File::default() } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use slate::steps::Step;
    use slate::tree::Target;

    #[test]
    fn each_test_block_is_a_test_with_its_tags_lines_and_json_steps() {
        let text = "test \"one\" @smoke {\n  tap #send\n  record \"r\" as mp4\n  stop record \"r\"\n}\n\ntest \"two\" {\n  type \"hi\" into #m\n}\n";
        let tests = tests(Path::new("dir/a.slate"), text, &mut unexpanded).unwrap();
        let [one, two] = &tests[..] else { panic!("{tests:?}") };
        assert_eq!(
            (one.name.as_str(), one.tags.as_slice(), one.file.as_str()),
            ("one", &["smoke".to_owned()][..], "dir/a.slate")
        );
        assert_eq!(one.lines.iter().map(|line| line.line).collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(one.lines[1].item, Item::Record { name: "r".into(), encoding: Some(Encoding::Mp4) });
        assert!(one.records());
        assert_eq!(
            one.expanded.as_deref().map(slate::steps::parse),
            Some(Ok(vec![Step::Press(Target::Id("send".into()))]))
        );
        assert_eq!(two.steps(), [Step::Focus(Target::Id("m".into())), Step::Type("hi".into())]);
        assert_eq!(two.lines.iter().map(|line| line.line).collect::<Vec<_>>(), [8, 8]);
    }

    #[test]
    fn problems_name_the_file_line_and_column() {
        let said = tests(Path::new("a.slate"), "test \"t\" {\n  wiggle\n  click\n}\n", &mut unexpanded).unwrap_err();
        let lines: Vec<&str> = said.lines().collect();
        assert!(lines[0].starts_with("a.slate:2:3: `wiggle` isn't a step"), "{said}");
        assert_eq!(lines[1..3], ["    wiggle", "    ^"]);
        assert!(lines[3].starts_with("a.slate:3:8: expected a selector"), "{said}");
        assert!(tests(Path::new("a.slate"), "// nothing\n", &mut unexpanded).unwrap_err().contains("no tests in it"));
    }

    #[test]
    fn the_app_block_is_a_layer_read_from_the_file_s_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.slate");
        let text = "app {\n  run \"bin/app\" \"--sample\"\n  size 800x500\n  env A \"1\"\n  locale fr\n  text_size 2\n}\ntest \"t\" {\n}\n";
        std::fs::write(&path, text).unwrap();
        let layer = app_layer(&path).unwrap();
        assert_eq!(layer.path, path);
        assert_eq!(layer.file.app.path.as_deref(), Some("bin/app"));
        assert_eq!(layer.file.app.args, Some(vec!["--sample".to_owned()]));
        assert_eq!(layer.file.app.size.as_deref(), Some("800x500"));
        assert_eq!(layer.file.app.env, Some(BTreeMap::from([("A".to_owned(), "1".to_owned())])));
        let look = layer.file.app.look().unwrap();
        assert_eq!(look.values().collect::<Vec<_>>(), [("SLATE_TEXT_SIZE", "2"), ("SLATE_LOCALE", "fr")]);
        // A file that imports still has its app block read.
        std::fs::write(dir.path().join("h.slate"), "fn f() {\n  tap #a\n}\n").unwrap();
        std::fs::write(&path, format!("import \"h.slate\"\n{text}")).unwrap();
        assert_eq!(app_layer(&path).unwrap().file.app.path.as_deref(), Some("bin/app"));
        std::fs::write(&path, "test \"t\" {\n}\n").unwrap();
        assert_eq!(app_layer(&path), None);
        assert_eq!(app_layer(&dir.path().join("t.json")), None);
    }

    #[test]
    fn imports_and_the_global_file_have_their_variables_filled_in() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("slate.toml"), "").unwrap();
        std::fs::write(dir.path().join(GLOBAL_FILE), "alias who = #${WHO}\n").unwrap();
        std::fs::create_dir(dir.path().join("t")).unwrap();
        std::fs::write(dir.path().join("t/h.slate"), "fn greet() {\n  type \"${HI}\"\n}\n").unwrap();
        let path = dir.path().join("t/a.slate");
        let text = "import \"./h.slate\"\ntest \"t\" {\n  greet()\n  tap who\n}\n";
        std::fs::write(&path, text).unwrap();
        let mut seen = Vec::new();
        let mut expand = |file: &Path, text: &str| {
            seen.push(file.file_name().unwrap().to_string_lossy().into_owned());
            Ok(text.replace("${WHO}", "ann").replace("${HI}", "hello"))
        };
        let test = tests(&path, text, &mut expand).unwrap().remove(0);
        seen.sort();
        assert_eq!(seen, [GLOBAL_FILE, "h.slate"]);
        let greet = &test.functions["greet"];
        assert!(greet.from.as_ref().unwrap().file.ends_with("t/h.slate"), "{greet:?}");
        assert_eq!(greet.lines[0].item, Item::Step(Step::Type("hello".into())));
        assert!(format!("{:?}", test.lines[1].item).contains("ann"), "{:?}", test.lines[1]);

        // The global file isn't imported into itself, and a variable it
        // can't fill in names the file.
        assert!(library(&dir.path().join(GLOBAL_FILE)) == Some(0));
        let said = tests(&path, text, &mut |file: &Path, text: &str| {
            if file.ends_with("h.slate") { Err("HI isn't set".into()) } else { Ok(text.to_owned()) }
        })
        .unwrap_err();
        assert!(said.contains("h.slate: HI isn't set"), "{said}");
    }
}
