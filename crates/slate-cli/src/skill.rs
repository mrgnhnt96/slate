//! What an agent reads to use slate: `slate skill`, a guide bundled in the
//! binary, so it always matches the slate that prints it; `slate
//! capabilities`, what slate can do, grouped, a command each; and `slate
//! init-agents`, which points a project's CLAUDE.md and AGENTS.md at them.

use std::path::{Path, PathBuf};

use clap::Command;
use serde::Serialize;
use serde_json::json;

use crate::report::{Code, Exit};

#[derive(Debug, clap::Args)]
pub struct SkillArgs {
    /// The page: overview (the default), tests, run, phones, project, environments or checks.
    #[arg(value_name = "TOPIC")]
    pub topic: Option<String>,
    /// Write the guide to $SLATE_HOME/skill/<version>/ (SKILL.md and a file a topic) and print the page's path,
    /// for an agent that loads skills from files.
    #[arg(long)]
    pub path: bool,
    /// Print the page, its title and every topic as one JSON object.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, clap::Args)]
pub struct CapabilitiesArgs {
    /// Print the groups and their commands as a JSON list.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, clap::Args)]
pub struct InitAgentsArgs {
    /// The project's folder. The current one when left out.
    #[arg(value_name = "FOLDER", default_value = ".")]
    pub folder: PathBuf,
    /// Replace a slate block already in a file even when it differs from this slate's.
    #[arg(long, conflicts_with = "print")]
    pub force: bool,
    /// Print the block instead of writing any file.
    #[arg(long)]
    pub print: bool,
    /// Say what was done to each file as a JSON list.
    #[arg(long)]
    pub json: bool,
}

/// A page of the guide.
struct Page {
    name: &'static str,
    summary: &'static str,
    text: &'static str,
}

const PAGES: &[Page] = &[
    Page {
        name: "overview",
        summary: "the loop from finding the app to a passing run, exit codes, and where to look things up",
        text: include_str!("skill/overview.md"),
    },
    Page {
        name: "tests",
        summary: "writing .slate tests: selectors, steps, checks, values, functions and imports",
        text: include_str!("skill/tests.md"),
    },
    Page {
        name: "run",
        summary: "running tests, reading report.json, rerunning what failed, debugging, baselines",
        text: include_str!("skill/run.md"),
    },
    Page {
        name: "phones",
        summary: "connecting to an app on Android, a simulator, an iPhone or the Mac, and touches the OS sends",
        text: include_str!("skill/phones.md"),
    },
    Page {
        name: "project",
        summary: "slate.toml, variables and secrets, instances, parallel runs, the time and look",
        text: include_str!("skill/project.md"),
    },
    Page {
        name: "environments",
        summary: "[env.<name>]: devices, builds, permissions, needs, and builds from a URL",
        text: include_str!("skill/environments.md"),
    },
    Page {
        name: "checks",
        summary: "slate doctor ids and accessibility, pick and record",
        text: include_str!("skill/checks.md"),
    },
];

const VERSION: &str = env!("CARGO_PKG_VERSION");

impl Page {
    fn find(name: &str) -> Option<&'static Page> {
        PAGES.iter().find(|page| page.name.eq_ignore_ascii_case(name))
    }

    fn title(&self) -> &'static str {
        self.text.lines().next().and_then(|line| line.strip_prefix("# ")).expect("a page starts with its title")
    }

    /// The page as `slate skill` prints it: its title, the slate it's for,
    /// its text and, for the overview, every topic. In files, a topic is
    /// named by its file beside the overview.
    fn render(&self, files: bool) -> String {
        let (title, rest) = self.text.split_once('\n').expect("a page has more than its title");
        let mut text = format!("{title}\n\nFor slate {VERSION}.\n{rest}");
        if self.name == "overview" {
            for page in &PAGES[1..] {
                let name = if files {
                    format!("[{}]({}.md)", page.name, page.name)
                } else {
                    format!("`slate skill {}`", page.name)
                };
                text.push_str(&format!("- {name}: {}\n", page.summary));
            }
        } else {
            text.push_str("\n`slate skill` has the loop and the rest of the topics.\n");
        }
        text
    }
}

/// `slate skill`: a page of the guide, printed or written to files.
pub fn skill(args: &SkillArgs) -> Result<Code, Exit> {
    let name = args.topic.as_deref().unwrap_or("overview");
    let page = Page::find(name).ok_or_else(|| {
        let names: Vec<&str> = PAGES.iter().map(|page| page.name).collect();
        Exit::parse(format!("there's no topic {name:?}; slate skill has {}", names.join(", ")))
    })?;
    if args.path {
        let dir = home().map_err(Exit::config)?.join("skill").join(VERSION);
        let files = write_guide(&dir).map_err(Exit::config)?;
        let path = dir.join(if page.name == "overview" { "SKILL.md".into() } else { format!("{}.md", page.name) });
        if args.json {
            let files: Vec<String> = files.iter().map(|file| file.display().to_string()).collect();
            println!("{}", json!({ "path": path.display().to_string(), "files": files }));
        } else {
            println!("{}", path.display());
        }
        return Ok(Code::Pass);
    }
    if args.json {
        let topics: Vec<_> = PAGES
            .iter()
            .map(|page| json!({ "name": page.name, "title": page.title(), "summary": page.summary }))
            .collect();
        let json = json!({
            "topic": page.name,
            "title": page.title(),
            "summary": page.summary,
            "version": VERSION,
            "text": page.render(false),
            "topics": topics,
        });
        println!("{}", serde_json::to_string_pretty(&json).expect("a page is JSON"));
    } else {
        print!("{}", page.render(false));
    }
    Ok(Code::Pass)
}

/// `$SLATE_HOME`, or `~/.slate`.
fn home() -> Result<PathBuf, String> {
    match std::env::var_os("SLATE_HOME") {
        Some(home) => Ok(PathBuf::from(home)),
        None => Ok(PathBuf::from(std::env::var_os("HOME").ok_or("HOME isn't set")?).join(".slate")),
    }
}

/// The overview as an agent's skill file: its name and when to use it,
/// then the page.
fn skill_file() -> String {
    let overview = Page::find("overview").expect("the overview");
    format!(
        "---\nname: slate\ndescription: Drive and test apps with slate: a GPUI app on the Mac run hidden, or an app on \
         Android, an iOS simulator, an iPhone or the Mac through its own slate server. Use when writing, running or \
         fixing .slate tests or steps files, reading a slate run's report.json, connecting to an app with slate, or \
         setting up slate.toml.\n---\n\n{}",
        overview.render(true)
    )
}

/// Writes the guide into `dir`, each file only when it differs, and says
/// every file's path.
fn write_guide(dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("making {}: {error}", dir.display()))?;
    let mut files = vec![(dir.join("SKILL.md"), skill_file())];
    files.extend(PAGES[1..].iter().map(|page| (dir.join(format!("{}.md", page.name)), page.render(true))));
    for (path, text) in &files {
        if std::fs::read_to_string(path).ok().as_deref() != Some(text.as_str()) {
            std::fs::write(path, text).map_err(|error| format!("writing {}: {error}", path.display()))?;
        }
    }
    Ok(files.into_iter().map(|(path, _)| path).collect())
}

/// What slate can do, a group at a time, and the commands that do it.
struct Group {
    name: &'static str,
    summary: &'static str,
    commands: &'static [&'static str],
}

const GROUPS: &[Group] = &[
    Group {
        name: "Screenshots and trees",
        summary: "Shoot a GPUI app hidden, or a connected app; read its accessibility tree.",
        commands: &["shoot", "shot", "tree"],
    },
    Group {
        name: "Tests",
        summary: "Play .slate and steps files as tests, with reports, captures and baselines; check them without \
                  running.",
        commands: &["drive", "check"],
    },
    Group {
        name: "Apps with their own server",
        summary: "Launch or attach to an app on Android, an iOS simulator, an iPhone or the Mac, act on it and see \
                  what slate left running.",
        commands: &["connect", "disconnect", "act", "procs"],
    },
    Group {
        name: "Projects and instances",
        summary: "Read slate.toml's settings, and keep hidden instances of its app up for the runs to come.",
        commands: &["config", "up", "health", "cleanup"],
    },
    Group {
        name: "Environments and builds",
        summary: "Check environments without a device, set a device's build and permissions up before the tests, \
                  and fetch a build from a URL into the cache.",
        commands: &["env check", "env up", "build fetch"],
    },
    Group {
        name: "Checking an app",
        summary: "Find duplicate and missing ids and accessibility problems; time the touches the OS sends.",
        commands: &["doctor ids", "doctor accessibility", "bench os-taps"],
    },
    Group {
        name: "Writing tests by hand",
        summary: "Point at a control to get its selector, or use the app and get a test.",
        commands: &["pick", "record"],
    },
    Group {
        name: "Looking things up",
        summary: "Every step, command, name and code, and a guide, for a person or, with --json, an agent.",
        commands: &["steps", "help", "explain", "skill", "capabilities", "init-agents"],
    },
];

#[derive(Serialize)]
struct Capability {
    command: String,
    about: String,
}

/// `slate capabilities`: [`GROUPS`], each command with what `root` says it
/// does.
pub fn capabilities(root: &Command, args: &CapabilitiesArgs) -> Result<Code, Exit> {
    let name = root.get_name();
    let mut groups = Vec::new();
    for group in GROUPS {
        let commands: Vec<Capability> = group
            .commands
            .iter()
            .map(|path| Capability {
                command: format!("{name} {path}"),
                about: find(root, path)
                    .and_then(|command| command.get_about())
                    .map(|about| first_sentence(&about.to_string()))
                    .unwrap_or_default(),
            })
            .collect();
        groups.push((group, commands));
    }
    if args.json {
        let json: Vec<_> = groups
            .iter()
            .map(|(group, commands)| json!({ "group": group.name, "summary": group.summary, "commands": commands }))
            .collect();
        println!("{}", serde_json::to_string_pretty(&json).expect("capabilities are JSON"));
        return Ok(Code::Pass);
    }
    let width = groups.iter().flat_map(|(_, commands)| commands).map(|c| c.command.len()).max().unwrap_or(0);
    let text: Vec<String> = groups
        .iter()
        .map(|(group, commands)| {
            let mut text = format!("{}: {}", group.name, group.summary);
            for command in commands {
                text.push_str(&format!("\n  {:width$}  {}", command.command, command.about));
            }
            text
        })
        .collect();
    println!("{}\n\nslate help <command> says one in full; slate skill is the guide", text.join("\n\n"));
    Ok(Code::Pass)
}

/// A command's about up to its first full stop; `slate help` has the rest.
fn first_sentence(about: &str) -> String {
    match about.find(". ") {
        Some(end) => about[..end].to_string(),
        None => about.trim_end_matches('.').to_string(),
    }
}

/// The command at `path` (`doctor ids`) under `root`, when it's shown.
fn find<'a>(root: &'a Command, path: &str) -> Option<&'a Command> {
    let mut command = root;
    for word in path.split(' ') {
        command = command.find_subcommand(word).filter(|found| !found.is_hide_set())?;
    }
    Some(command)
}

const BEGIN: &str = "<!-- slate:begin (slate init-agents writes this block) -->";
const BEGIN_MARK: &str = "<!-- slate:begin";
const END: &str = "<!-- slate:end -->";
const FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// The block `slate init-agents` puts in each file.
pub fn block() -> String {
    let topics: Vec<&str> = PAGES[1..].iter().map(|page| page.name).collect();
    format!(
        "{BEGIN}\n## Testing with slate\n\nThis project's app is tested with slate. Before writing, running or fixing \
         a slate test (`.slate` files, steps files, `slate.toml`), run `slate skill` and follow it: it's the guide for \
         the slate installed here.\n\n- `slate skill <topic>`: {}.\n- `slate steps <words>`: every step and `.slate` \
         line, with its syntax and an example.\n- `slate explain <name>`: what an exit code, error code, `slate.toml` \
         key, permission, need or step means.\n- `slate help <command> --json` and `slate capabilities`: every \
         command, and what slate can do.\n- `slate check <files>` before a run; after one, read \
         `<out>/report.json`.\n{END}\n",
        topics.join(", ")
    )
}

/// What `slate init-agents` did to a file.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Done {
    /// It wasn't there; it's the block now.
    Created,
    /// The block went at its end.
    Added,
    /// Its block was replaced (`--force`).
    Replaced,
    /// It has the block already.
    UpToDate,
    /// It's AGENTS.md by another name, or imports it.
    Skipped,
    /// Its block differs, and `--force` wasn't given; or it can't be
    /// read as one.
    Refused,
}

#[derive(Debug, Serialize)]
struct Outcome {
    file: String,
    done: Done,
    #[serde(skip_serializing_if = "String::is_empty")]
    why: String,
}

/// `slate init-agents`: the block in AGENTS.md and CLAUDE.md, each made
/// when missing. A file whose block differs is left as it is without
/// `--force`, and the command exits 4.
pub fn init_agents(args: &InitAgentsArgs) -> Result<Code, Exit> {
    let block = block();
    if args.print {
        print!("{block}");
        return Ok(Code::Pass);
    }
    if !args.folder.is_dir() {
        return Err(Exit::config(format!("{} isn't a folder", args.folder.display())));
    }
    let outcomes = write_agents(&args.folder, &block, args.force).map_err(Exit::config)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&outcomes).expect("outcomes are JSON"));
    } else {
        for outcome in &outcomes {
            let done = serde_json::to_value(&outcome.done).expect("a word");
            let done = done.as_str().expect("a word").replace('-', " ");
            match outcome.why.as_str() {
                "" => println!("{}: {done}", outcome.file),
                why => println!("{}: {done}: {why}", outcome.file),
            }
        }
    }
    if outcomes.iter().any(|outcome| outcome.done == Done::Refused) {
        return Err(Exit::config("a file's slate block wasn't written; --force replaces it"));
    }
    Ok(Code::Pass)
}

fn write_agents(folder: &Path, block: &str, force: bool) -> Result<Vec<Outcome>, String> {
    let mut outcomes = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    for name in FILES {
        let path = folder.join(name);
        let outcome = |done, why: &str| Outcome { file: path.display().to_string(), done, why: why.into() };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("reading {}: {error}", path.display())),
        };
        if let Ok(real) = path.canonicalize() {
            if seen.contains(&real) {
                outcomes.push(outcome(Done::Skipped, "it's the same file as AGENTS.md"));
                continue;
            }
            seen.push(real);
        }
        if name == "CLAUDE.md"
            && let Some(text) = &text
            && text.lines().any(|line| line.trim() == "@AGENTS.md")
            && !text.contains(BEGIN_MARK)
        {
            outcomes.push(outcome(Done::Skipped, "it imports AGENTS.md"));
            continue;
        }
        let (done, new, why) = match text {
            None => (Done::Created, Some(block.to_string()), ""),
            Some(text) => match text.find(BEGIN_MARK) {
                None => {
                    let gap = if text.is_empty() || text.ends_with("\n\n") {
                        ""
                    } else if text.ends_with('\n') {
                        "\n"
                    } else {
                        "\n\n"
                    };
                    (Done::Added, Some(format!("{text}{gap}{block}")), "")
                }
                Some(start) => match text[start..].find(END) {
                    None => (Done::Refused, None, "it has a slate:begin line with no slate:end after it"),
                    Some(end) => {
                        let mut end = start + end + END.len();
                        if text[end..].starts_with('\n') {
                            end += 1;
                        }
                        if text[start..end] == *block {
                            (Done::UpToDate, None, "")
                        } else if force {
                            (Done::Replaced, Some(format!("{}{block}{}", &text[..start], &text[end..])), "")
                        } else {
                            (Done::Refused, None, "its slate block differs from this slate's; --force replaces it")
                        }
                    }
                },
            },
        };
        if let Some(new) = new {
            std::fs::write(&path, new).map_err(|error| format!("writing {}: {error}", path.display()))?;
        }
        outcomes.push(outcome(done, why));
    }
    Ok(outcomes)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use clap::CommandFactory;

    use super::*;

    fn root() -> Command {
        crate::Cli::command()
    }

    /// Every shown command, as its path: `doctor ids` for one with
    /// subcommands.
    fn paths(command: &Command, prefix: &str, into: &mut BTreeSet<String>) {
        for sub in command.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            let path =
                if prefix.is_empty() { sub.get_name().to_string() } else { format!("{prefix} {}", sub.get_name()) };
            if sub.has_subcommands() {
                paths(sub, &path, into);
            } else {
                into.insert(path);
            }
        }
    }

    #[test]
    fn capabilities_name_every_command_once() {
        let mut commands = BTreeSet::new();
        paths(&root(), "", &mut commands);
        let mut grouped = BTreeSet::new();
        for group in GROUPS {
            for command in group.commands {
                assert!(grouped.insert(command.to_string()), "{command} is in two groups");
            }
        }
        let missing: Vec<_> = commands.difference(&grouped).collect();
        assert!(missing.is_empty(), "slate capabilities leaves out {missing:?}: add each to a group");
        let extra: Vec<_> = grouped.difference(&commands).collect();
        assert!(extra.is_empty(), "slate capabilities names {extra:?}, which aren't commands");
        for command in &grouped {
            let about = find(&root(), command).and_then(|found| found.get_about()).map(|about| about.to_string());
            assert!(about.is_some_and(|about| !about.is_empty()), "slate {command} says nothing about itself");
        }
    }

    /// The code in a page: its fenced blocks' lines and its inline spans.
    fn code(text: &str) -> Vec<String> {
        let mut code = Vec::new();
        let mut fenced = false;
        for line in text.lines() {
            if line.starts_with("```") {
                fenced = !fenced;
            } else if fenced {
                code.push(line.to_string());
            } else {
                code.extend(line.split('`').skip(1).step_by(2).map(String::from));
            }
        }
        code
    }

    /// Every `slate …` the guide and the block name is a command, and each
    /// `--flag` before an app's `--` is one it takes.
    #[test]
    fn every_command_and_flag_the_guide_names_is_slates() {
        let root = root();
        let mut texts: Vec<(String, String)> =
            PAGES.iter().map(|page| (page.name.to_string(), page.render(false))).collect();
        texts.push(("the init-agents block".into(), block()));
        let mut checked = 0;
        for (page, text) in &texts {
            for line in code(text) {
                let Some(rest) = line.trim().strip_prefix("slate ") else { continue };
                let mut command = &root;
                let mut path = vec!["slate".to_string()];
                let mut words = rest.split_whitespace().take_while(|word| *word != "#");
                for word in words.by_ref() {
                    if word == "--" {
                        break;
                    }
                    if let Some(sub) =
                        command.find_subcommand(word).filter(|_| path.len() == 1 || command.has_subcommands())
                    {
                        command = sub;
                        path.push(sub.get_name().to_string());
                        continue;
                    }
                    assert!(path.len() > 1, "{page}: `{line}` names no command");
                    // explain and steps take words, flags too.
                    if let Some(flag) = word.strip_prefix("--")
                        && !["explain", "steps"].contains(&path[1].as_str())
                    {
                        let flag = flag.split('=').next().expect("a flag");
                        let takes = command.get_arguments().any(|arg| {
                            arg.get_long() == Some(flag)
                                || arg.get_visible_aliases().is_some_and(|aliases| aliases.contains(&flag))
                        });
                        assert!(takes, "{page}: `{line}`: {} takes no --{flag}", path.join(" "));
                    }
                }
                checked += 1;
            }
        }
        assert!(checked > 40, "only {checked} commands found in the guide");
    }

    #[test]
    fn every_page_has_a_title_and_the_overview_lists_the_rest() {
        let overview = Page::find("overview").unwrap().render(false);
        for page in PAGES {
            assert!(!page.title().is_empty());
            if page.name != "overview" {
                assert!(
                    overview.contains(&format!("`slate skill {}`", page.name)),
                    "the overview misses {}",
                    page.name
                );
            }
        }
        assert!(Page::find("TESTS").is_some());
    }

    #[test]
    fn an_unknown_topic_exits_2() {
        let args = SkillArgs { topic: Some("nothing".into()), path: false, json: false };
        assert_eq!(skill(&args).expect_err("no such topic").code, Code::Parse);
    }

    #[test]
    fn the_guide_writes_to_files_once() {
        let dir = tempfile::tempdir().unwrap();
        let files = write_guide(dir.path()).unwrap();
        assert_eq!(files.len(), PAGES.len());
        let skill = std::fs::read_to_string(dir.path().join("SKILL.md")).unwrap();
        assert!(skill.starts_with("---\nname: slate\ndescription: "), "{skill}");
        assert!(skill.contains("[tests](tests.md)"), "{skill}");
        assert!(std::fs::read_to_string(dir.path().join("checks.md")).unwrap().starts_with("# Checking an app"));
        let before = std::fs::metadata(dir.path().join("SKILL.md")).unwrap().modified().unwrap();
        write_guide(dir.path()).unwrap();
        assert_eq!(std::fs::metadata(dir.path().join("SKILL.md")).unwrap().modified().unwrap(), before);
    }

    fn dones(outcomes: &[Outcome]) -> Vec<&Done> {
        outcomes.iter().map(|outcome| &outcome.done).collect()
    }

    #[test]
    fn init_agents_makes_adds_and_keeps_the_block() {
        let dir = tempfile::tempdir().unwrap();
        let block = block();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Mine\n\nKeep this.").unwrap();
        let first = write_agents(dir.path(), &block, false).unwrap();
        assert_eq!(dones(&first), [&Done::Created, &Done::Added]);
        assert_eq!(std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(), block);
        let claude = std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap();
        assert_eq!(claude, format!("# Mine\n\nKeep this.\n\n{block}"));
        let again = write_agents(dir.path(), &block, false).unwrap();
        assert_eq!(dones(&again), [&Done::UpToDate, &Done::UpToDate]);
        assert_eq!(std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap(), claude);
    }

    #[test]
    fn init_agents_replaces_a_different_block_only_with_force() {
        let dir = tempfile::tempdir().unwrap();
        let old = format!("# Mine\n\n{BEGIN}\nan older guide\n{END}\nafter\n");
        std::fs::write(dir.path().join("AGENTS.md"), &old).unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "@AGENTS.md\n").unwrap();
        let refused = write_agents(dir.path(), &block(), false).unwrap();
        assert_eq!(dones(&refused), [&Done::Refused, &Done::Skipped]);
        assert_eq!(std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(), old);
        let forced = write_agents(dir.path(), &block(), true).unwrap();
        assert_eq!(dones(&forced), [&Done::Replaced, &Done::Skipped]);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
            format!("# Mine\n\n{}after\n", block())
        );
        assert_eq!(std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap(), "@AGENTS.md\n");
    }

    #[test]
    fn init_agents_writes_a_linked_file_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "# Agents\n").unwrap();
        std::os::unix::fs::symlink("AGENTS.md", dir.path().join("CLAUDE.md")).unwrap();
        let outcomes = write_agents(dir.path(), &block(), false).unwrap();
        assert_eq!(dones(&outcomes), [&Done::Added, &Done::Skipped]);
        let text = std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert_eq!(text.matches(BEGIN_MARK).count(), 1, "{text}");
    }
}
