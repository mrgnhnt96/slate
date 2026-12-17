//! `slate record <file.slate> -- <app>`: launch a GPUI app shown, as `slate
//! pick` does, and write what's done in it as a test in a `.slate` file.
//! The app records (`SLATE_RECORD`; its side is `slate`'s `record` module)
//! into a lines file this reads about every 200 ms, and the `.slate` file is
//! rewritten each time they change, so it holds the test so far while the
//! app runs and all of it once the app quits.
//!
//! `slate record <file.slate> --to <connection>`: record in an app that's
//! connected already, such as a Flutter app on a simulator, which draws the
//! overlay and sends each touch (the `overlay` module); Done in its overlay
//! stops.

use std::path::{Component, Path, PathBuf};

use slate::Size;
use slate::name::quote;
use slate::protocol::ENV_RECORD;

use crate::overlay::{self, Mode};
use crate::pick::{self, PickArgs};

/// A recorded test's name when none is given.
const DEFAULT_NAME: &str = "recorded";

#[derive(Debug, clap::Args)]
pub struct RecordArgs {
    /// The .slate file to write. A new one gets an app block that runs the
    /// app as launched here (with --to, a comment that says how to play it);
    /// one that's there keeps what it has, and the test goes at its end.
    #[arg(value_name = "FILE")]
    pub file: PathBuf,
    /// The test's name. "recorded" when left out ("recorded 2" and on when
    /// the file has one).
    #[arg(long = "test", short = 't', value_name = "NAME")]
    pub test: Option<String>,
    #[command(flatten)]
    pub shown: PickArgs,
}

/// `slate record`: runs until the app quits.
pub fn run(args: &RecordArgs) -> Result<(), String> {
    let file = &args.file;
    let before = match std::fs::read_to_string(file) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("reading {}: {error}", file.display())),
    };
    let name = test_name(before.as_deref(), args.test.as_deref())?;
    let head = |new: &dyn Fn() -> Result<String, String>| -> Result<String, String> {
        match &before {
            Some(text) if !text.trim().is_empty() => Ok(format!("{}\n\n", text.trim_end())),
            _ => Ok(format!("{}\n", new()?)),
        }
    };
    if let Some(to) = &args.shown.to {
        let head = head(&|| Ok(connection_note(to, file)))?;
        return on_connection(to, file, &head, &name);
    }
    let head = head(&|| app_block(file, &args.shown.app, args.shown.size))?;
    let write = |lines: &[String]| {
        std::fs::write(file, format!("{head}{}", test_block(&name, lines)))
            .map_err(|error| format!("writing {}: {error}", file.display()))
    };
    write(&[])?;
    let lines_file = std::env::temp_dir().join(format!("slate-record-{}.lines", std::process::id()));
    let _ = std::fs::remove_file(&lines_file);
    let mut written: Vec<String> = Vec::new();
    let mut problem = None;
    let status = pick::shown(
        &args.shown,
        (ENV_RECORD, &lines_file.to_string_lossy()),
        |app| {
            format!(
                "recording {:?} in {}: use the app, option-click a control to check what it shows or its state. \
                 Each step goes into {} as it's done. Quit the app to stop.",
                name,
                app,
                file.display()
            )
        },
        || {
            let Ok(text) = std::fs::read_to_string(&lines_file) else {
                return;
            };
            let lines: Vec<String> = text.lines().map(str::to_owned).collect();
            if lines == written {
                return;
            }
            match write(&lines) {
                Ok(()) => written = lines,
                Err(error) => problem = Some(error),
            }
        },
    );
    let _ = std::fs::remove_file(&lines_file);
    let _ = std::fs::remove_file(lines_file.with_extension("next"));
    if let Some(problem) = problem {
        return Err(problem);
    }
    let status = status?;
    println!("recorded {} lines into {} as test {}", written.len(), file.display(), quote(&name));
    if status.success() { Ok(()) } else { Err(format!("the app quit with {status}")) }
}

/// `slate record --to`: records until Done in the app's overlay, or Enter
/// here.
fn on_connection(to: &str, file: &Path, head: &str, name: &str) -> Result<(), String> {
    let client = pick::connection(to)?;
    let write = |lines: &[String]| {
        std::fs::write(file, format!("{head}{}", test_block(name, lines)))
            .map_err(|error| format!("writing {}: {error}", file.display()))
    };
    write(&[])?;
    println!(
        "recording {} in {to}: use the app; Check, then a touch on a control, checks what it shows or its state. Each \
         step goes into {} as it's done. Done in the app, or Enter here, stops.",
        quote(name),
        file.display()
    );
    let mut written: Vec<String> = Vec::new();
    let session = overlay::watch(
        &client,
        Mode::Record,
        |_| {},
        |session| {
            let lines = session.lines();
            if lines != written {
                write(&lines)?;
                written = lines;
            }
            Ok(())
        },
    )?;
    let lines = session.lines();
    write(&lines)?;
    println!("recorded {} lines into {} as test {}", lines.len(), file.display(), quote(name));
    Ok(())
}

/// The top of a new file recorded on a connection, which has no app block:
/// how to play it.
fn connection_note(to: &str, file: &Path) -> String {
    format!(
        "// Recorded with slate record --to {to}. Play it on the app connected as {to}:\n// slate drive --to {to} \
         --steps {}\n",
        file.display()
    )
}

/// The test's name: the one given, when the file has no test by it, else
/// the first of "recorded", "recorded 2", … it has none by.
fn test_name(text: Option<&str>, given: Option<&str>) -> Result<String, String> {
    let taken = |name: &str| text.is_some_and(|text| has_test(text, name));
    if let Some(name) = given {
        if taken(name) {
            return Err(format!("the file has a test {} already: give another name with --test", quote(name)));
        }
        return Ok(name.to_owned());
    }
    let name = (1..)
        .map(|n| if n == 1 { DEFAULT_NAME.to_owned() } else { format!("{DEFAULT_NAME} {n}") })
        .find(|name| !taken(name))
        .unwrap_or_else(|| DEFAULT_NAME.to_owned());
    Ok(name)
}

/// Whether a file's text has a test by that name: as read, or, when it
/// can't be read alone (it imports, or has a problem), as written.
fn has_test(text: &str, name: &str) -> bool {
    match slate::test_lang::parse(text) {
        Ok(file) => file.tests.iter().any(|test| test.name == name),
        Err(_) => text.contains(&format!("test {}", quote(name))),
    }
}

/// The app block of a new file: the app as launched here, its path read
/// from the file's folder (a bare program name stays one, found on the
/// PATH), and the size when one was given.
fn app_block(file: &Path, app: &[String], size: Option<Size>) -> Result<String, String> {
    let (program, rest) = app.split_first().ok_or("no app to launch: give it after --")?;
    let program = if program.contains('/') {
        let folder = file.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let folder = std::fs::canonicalize(folder).map_err(|error| format!("reading {}: {error}", folder.display()))?;
        let path = std::fs::canonicalize(program).map_err(|error| format!("finding {program}: {error}"))?;
        relative(&path, &folder).to_string_lossy().into_owned()
    } else {
        program.clone()
    };
    let run: Vec<String> = std::iter::once(&program).chain(rest).map(|word| quote(word)).collect();
    let mut block = format!("app {{\n  run {}\n", run.join(" "));
    if let Some(size) = size {
        block.push_str(&format!("  size {size}\n"));
    }
    block.push_str("}\n");
    Ok(block)
}

/// `path` from `folder`, both absolute.
fn relative(path: &Path, folder: &Path) -> PathBuf {
    let path: Vec<Component> = path.components().collect();
    let folder: Vec<Component> = folder.components().collect();
    let shared = path.iter().zip(&folder).take_while(|(a, b)| a == b).count();
    let mut relative = PathBuf::new();
    for _ in shared..folder.len() {
        relative.push("..");
    }
    for component in &path[shared..] {
        relative.push(component);
    }
    relative
}

fn test_block(name: &str, lines: &[String]) -> String {
    let body: String = lines.iter().map(|line| format!("  {line}\n")).collect();
    format!("test {} {{\n{body}}}\n", quote(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_runs_the_app_from_its_folder() {
        let dir = std::env::temp_dir().join(format!("slate-record-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/app"), "").unwrap();
        let app = [dir.join("bin/app").to_string_lossy().into_owned(), "--sample".to_owned()];
        let block = app_block(&dir.join("tests/new.slate"), &app, Some(Size { width: 800., height: 500. })).unwrap();
        assert_eq!(block, "app {\n  run \"../bin/app\" \"--sample\"\n  size 800x500\n}\n");
        let block = app_block(Path::new("new.slate"), &["hello".to_owned()], None).unwrap();
        assert_eq!(block, "app {\n  run \"hello\"\n}\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_written_file_reads_back() {
        let lines = ["wait for #clicker", "click #clicker", "type \"hi\"", "expect #clicker shows \"Clicked 1 times\""]
            .map(str::to_owned);
        let text = format!("{}\n{}", "app {\n  run \"hello\"\n}\n", test_block("recorded", &lines));
        let file = slate::test_lang::parse(&text).unwrap();
        assert_eq!(file.tests.len(), 1);
        assert_eq!(file.tests[0].name, "recorded");
        assert!(slate::test_lang::parse(&test_block("empty", &[])).is_ok(), "before the first step");
    }

    #[test]
    fn a_file_recorded_on_a_connection_says_how_to_play_it() {
        let note = connection_note("phone", Path::new("tests/add.slate"));
        assert_eq!(
            note,
            "// Recorded with slate record --to phone. Play it on the app connected as phone:\n// slate drive --to \
             phone --steps tests/add.slate\n"
        );
        let text = format!("{note}\n{}", test_block("recorded", &["tap #add".to_owned()]));
        assert_eq!(slate::test_lang::parse(&text).unwrap().tests.len(), 1);
    }

    #[test]
    fn a_name_the_file_has_is_not_taken_again() {
        let text = "test \"recorded\" {\n  click #a\n}\n";
        assert_eq!(test_name(None, None).unwrap(), "recorded");
        assert_eq!(test_name(Some(text), None).unwrap(), "recorded 2");
        assert_eq!(test_name(Some(text), Some("sign in")).unwrap(), "sign in");
        assert!(test_name(Some(text), Some("recorded")).is_err());
        // A file that imports can't be read alone: its text is searched.
        let importing = "import \"steps.slate\"\ntest \"recorded\" {\n  click #a\n}\n";
        assert!(test_name(Some(importing), Some("recorded")).is_err());
    }
}
