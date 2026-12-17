//! `slate doctor`: what makes an app hard to test or to use. Each check reads
//! one screen of a connected app, or every screen some tests pass through.
//! `slate doctor ids` reports accessibility ids two nodes share and controls
//! with none; `slate doctor accessibility` ([`a11y`]) what a person using
//! VoiceOver or a keyboard runs into.

pub mod a11y;

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;
use slate::select::Selector;
use slate::tree::{Node, Tree};

use crate::client::Client;
use crate::launch::ProjectArgs;
use crate::report::{Code, Exit, Format, Problem};
use crate::{DriveArgs, connect, remote, run};

#[derive(Debug, clap::Args)]
pub struct DoctorArgs {
    /// Tests to play, checking the screen as each starts and after each of its steps. Without them, only the
    /// screen the connection shows now is checked.
    #[arg(long, num_args = 1.., value_name = "FILE")]
    pub steps: Vec<PathBuf>,
    /// A connection from slate connect --as: whose screen to check [default: app], or what to play --steps
    /// through.
    #[arg(long, value_name = "NAME")]
    pub to: Option<String>,
    /// What to leave out: a file of selectors, one a line, // before a comment. The nodes they pick aren't
    /// checked.
    #[arg(long, value_name = "FILE")]
    pub skip: Option<PathBuf>,
    /// Print what was found as one JSON object.
    #[arg(long)]
    pub json: bool,
    /// Keep the run folder of --steps here (its reports and shots) rather than throw it away.
    #[arg(long, requires = "steps")]
    pub out: Option<PathBuf>,
    #[command(flatten)]
    pub project: ProjectArgs,
    /// With --steps: play only the tests with any of these tags.
    #[arg(long = "tags", value_name = "TAG", value_parser = crate::tag, value_delimiter = ',', requires = "steps")]
    pub tag: Vec<String>,
    /// With --steps: leave out the tests with any of these tags.
    #[arg(long = "exclude-tags", value_name = "TAG", value_parser = crate::tag, value_delimiter = ',',
          requires = "steps")]
    pub skip_tag: Vec<String>,
    /// With --steps: play only the tests whose name has this in it.
    #[arg(short = 't', long = "test", value_name = "NAME", requires = "steps")]
    pub test: Vec<String>,
    /// With --steps: the app to launch and its arguments, after `--`, as for slate drive.
    #[arg(last = true, value_name = "APP", requires = "steps", conflicts_with = "to")]
    pub app: Vec<String>,
}

/// An id that two nodes or more of one screen share.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Duplicate {
    pub id: String,
    /// The most nodes one screen had with it.
    pub count: usize,
    /// What they are: `Button "Send"`.
    pub nodes: Vec<String>,
    /// The screen it was first seen on.
    pub at: String,
}

/// A control with no id.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Missing {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The id of the nearest node around it that has one.
    #[serde(rename = "in", skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
    /// The most alike controls one screen had.
    pub count: usize,
    pub at: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Findings {
    pub screens: usize,
    /// Screens the app didn't give.
    pub unread: usize,
    pub duplicates: Vec<Duplicate>,
    pub missing: Vec<Missing>,
    /// How many different nodes the skip file left out.
    pub skipped: usize,
    #[serde(skip)]
    skipped_nodes: BTreeSet<String>,
}

/// Something that looks over each screen some tests pass through.
pub trait Look: Send + Sync {
    /// Checks the screen the app shows now; `at` says which that is.
    fn see(&self, client: &Client, at: &str);
}

/// Looks over the screens it's given for ids.
#[derive(Default)]
pub struct Walk {
    skips: Vec<Selector>,
    found: Mutex<Findings>,
}

impl Walk {
    pub fn new(skips: Vec<Selector>) -> Self {
        Self { skips, found: Mutex::default() }
    }

    fn found(&self) -> MutexGuard<'_, Findings> {
        self.found.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn check(&self, tree: &Tree, at: &str) {
        let skipped: Vec<*const Node> =
            self.skips.iter().flat_map(|skip| skip.select(tree)).map(std::ptr::from_ref).collect();
        let mut nodes = Vec::new();
        shown(&tree.nodes, None, &mut nodes);

        let mut found = self.found();
        found.screens += 1;
        let mut ids: Vec<(&str, Vec<String>)> = Vec::new();
        let mut missing: Vec<Missing> = Vec::new();
        for (node, within) in nodes {
            if skipped.contains(&std::ptr::from_ref(node)) {
                found.skipped_nodes.insert(format!("{} {:?} {:?}", node.role, node.label, node.id));
                continue;
            }
            match node.id.as_deref().filter(|id| !id.is_empty()) {
                Some(id) => {
                    let what = what(&node.role, node.label.as_deref());
                    match ids.iter_mut().find(|(other, _)| *other == id) {
                        Some((_, nodes)) => nodes.push(what),
                        None => ids.push((id, vec![what])),
                    }
                }
                None if is_control(node) => {
                    let one = Missing {
                        role: node.role.clone(),
                        label: node.label.clone(),
                        within: within.map(str::to_owned),
                        count: 1,
                        at: at.to_owned(),
                    };
                    match missing.iter_mut().find(|other| alike(other, &one)) {
                        Some(other) => other.count += 1,
                        None => missing.push(one),
                    }
                }
                None => {}
            }
        }
        found.skipped = found.skipped_nodes.len();
        for (id, nodes) in ids.into_iter().filter(|(_, nodes)| nodes.len() > 1) {
            let one = Duplicate { id: id.to_owned(), count: nodes.len(), nodes, at: at.to_owned() };
            match found.duplicates.iter_mut().find(|other| other.id == one.id) {
                Some(other) if other.count < one.count => (other.count, other.nodes) = (one.count, one.nodes),
                Some(_) => {}
                None => found.duplicates.push(one),
            }
        }
        for one in missing {
            match found.missing.iter_mut().find(|other| alike(other, &one)) {
                Some(other) => other.count = other.count.max(one.count),
                None => found.missing.push(one),
            }
        }
    }
}

impl Look for Walk {
    fn see(&self, client: &Client, at: &str) {
        match client.tree() {
            Ok(answer) => self.check(&answer.tree(), at),
            Err(_) => self.found().unread += 1,
        }
    }
}

/// The nodes a selector would see, each with the id around it.
fn shown<'a>(nodes: &'a [Node], within: Option<&'a str>, into: &mut Vec<(&'a Node, Option<&'a str>)>) {
    for node in nodes.iter().filter(|node| !node.hidden) {
        into.push((node, within));
        shown(&node.children, node.id.as_deref().filter(|id| !id.is_empty()).or(within), into);
    }
}

fn alike(one: &Missing, other: &Missing) -> bool {
    one.role == other.role && one.label == other.label && one.within == other.within
}

/// Whether a test would want to act on it.
fn is_control(node: &Node) -> bool {
    const ACTIONS: [&str; 8] =
        ["press", "long_press", "set_text", "set_value", "increase", "decrease", "increment", "decrement"];
    const ROLES: [&str; 17] = [
        "button",
        "checkbox",
        "combobox",
        "link",
        "menuitem",
        "menuitemcheckbox",
        "menuitemradio",
        "multilinetextinput",
        "popupbutton",
        "radiobutton",
        "searchinput",
        "slider",
        "switch",
        "tab",
        "textfield",
        "textinput",
        "passwordinput",
    ];
    let role: String = node.role.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    let role = role.strip_prefix("ax").unwrap_or(&role);
    role != "window" && (ROLES.contains(&role) || node.actions.iter().any(|action| ACTIONS.contains(&action.as_str())))
}

fn what(role: &str, label: Option<&str>) -> String {
    match label {
        Some(label) => format!("{role} {label:?}"),
        None => role.to_owned(),
    }
}

/// The lines of a skip file that say something, with their numbers.
fn skip_lines(path: &Path) -> Result<Vec<(usize, String)>, Exit> {
    let text =
        std::fs::read_to_string(path).map_err(|error| Exit::config(format!("reading {}: {error}", path.display())))?;
    Ok(text
        .lines()
        .enumerate()
        .map(|(index, line)| (index + 1, line.trim()))
        // `#send` is a selector, so comments are `//`.
        .filter(|(_, line)| !line.is_empty() && !line.starts_with("//"))
        .map(|(number, line)| (number, line.to_owned()))
        .collect())
}

/// The selectors of a skip file.
fn skips(path: &Path) -> Result<Vec<Selector>, Exit> {
    skip_lines(path)?
        .into_iter()
        .map(|(number, line)| {
            Selector::parse(&line)
                .map_err(|error| Exit::parse(format!("{}:{number}: {}", path.display(), error.pointed(&line))))
        })
        .collect()
}

fn count(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn tell(found: &Findings, out: &mut impl Write) -> std::io::Result<()> {
    for duplicate in &found.duplicates {
        writeln!(
            out,
            "duplicate id #{}: {} nodes ({}), {}",
            duplicate.id,
            duplicate.count,
            duplicate.nodes.join(", "),
            duplicate.at
        )?;
    }
    for missing in &found.missing {
        let what = what(&missing.role, missing.label.as_deref());
        let within = missing.within.as_ref().map(|id| format!(" in #{id}")).unwrap_or_default();
        let times = if missing.count > 1 { format!(" × {}", missing.count) } else { String::new() };
        writeln!(out, "no id: {what}{within}{times}, {}", missing.at)?;
    }
    let mut notes = vec![format!("{} checked", count(found.screens, "screen", "screens"))];
    if found.unread > 0 {
        notes.push(format!("{} not read", found.unread));
    }
    if found.skipped > 0 {
        notes.push(format!("{} skipped", count(found.skipped, "node", "nodes")));
    }
    writeln!(
        out,
        "{}, {} with no id ({})",
        count(found.duplicates.len(), "duplicate id", "duplicate ids"),
        count(found.missing.iter().map(|missing| missing.count).sum(), "control", "controls"),
        notes.join(", ")
    )
}

/// `slate doctor ids`.
pub fn ids(args: &DoctorArgs) -> Result<Code, Exit> {
    let walk = Arc::new(Walk::new(args.skip.as_deref().map(skips).transpose()?.unwrap_or_default()));
    let code = walk_over(args, walk.clone())?;
    let found = walk.found();
    let clean = found.duplicates.is_empty() && found.missing.is_empty();
    finish(args, code, found.screens, &*found, clean, |out| tell(&found, out))
}

/// `slate doctor accessibility`.
pub fn accessibility(args: &DoctorArgs) -> Result<Code, Exit> {
    let walk = Arc::new(a11y::Walk::new(args.skip.as_deref().map(a11y::skips).transpose()?.unwrap_or_default()));
    let code = walk_over(args, walk.clone())?;
    let found = walk.found();
    finish(args, code, found.screens, &*found, found.findings.is_empty(), |out| a11y::tell(&found, out))
}

/// Shows `look` the screen the connection shows now, or, with `--steps`,
/// every screen the tests pass through. Gives how the tests ended.
fn walk_over(args: &DoctorArgs, look: Arc<dyn Look>) -> Result<Code, Exit> {
    if args.steps.is_empty() {
        let name = args.to.as_deref().unwrap_or(connect::DEFAULT_NAME);
        let client = remote::connection(name)?;
        client.tree().map_err(Problem::from)?;
        look.see(&client, "on the screen");
        return Ok(Code::Pass);
    }
    let thrown_away = tempfile::tempdir().map_err(|error| Exit::config(format!("making a run folder: {error}")))?;
    run::drive_with(&drive_args(args, thrown_away.path()), Some(look))
}

/// Prints what was found, as JSON or as `tell` says, and gives the code to
/// exit with: the tests' own, or 1 when something was found.
fn finish(
    args: &DoctorArgs,
    code: Code,
    screens: usize,
    found: &impl Serialize,
    clean: bool,
    tell: impl FnOnce(&mut std::io::StdoutLock<'static>) -> std::io::Result<()>,
) -> Result<Code, Exit> {
    if screens == 0 {
        return Err(Exit::connect("no screen was read: the tests' app has to serve its tree"));
    }
    let mut out = std::io::stdout().lock();
    let written = if args.json {
        serde_json::to_string_pretty(found).map_err(std::io::Error::from).and_then(|text| writeln!(out, "{text}"))
    } else {
        tell(&mut out)
    };
    written.map_err(|error| Exit::connect(format!("writing what was found: {error}")))?;
    Ok(if code == Code::Pass && !clean { Code::Failed } else { code })
}

/// The drive that walks `args.steps`.
fn drive_args(args: &DoctorArgs, thrown_away: &Path) -> DriveArgs {
    DriveArgs {
        steps: args.steps.clone(),
        out: args.out.clone().unwrap_or_else(|| thrown_away.to_path_buf()),
        project: ProjectArgs { config: args.project.config.clone(), vars: args.project.vars.clone() },
        size: None,
        wait: None,
        timeout: None,
        launch_timeout: None,
        parallel: None,
        fresh: false,
        to: args.to.clone(),
        env: None,
        look: Default::default(),
        format: Format::Text,
        shots: None,
        record: false,
        video: None,
        update_baselines: false,
        seed: None,
        break_at: Vec::new(),
        watch: false,
        failed: false,
        tag: args.tag.clone(),
        skip_tag: args.skip_tag.clone(),
        test: args.test.clone(),
        app: args.app.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Reply};

    fn node(role: &str, id: Option<&str>, label: Option<&str>, actions: &[&str], children: Vec<Node>) -> Node {
        Node {
            role: role.into(),
            id: id.map(str::to_owned),
            label: label.map(str::to_owned),
            actions: actions.iter().map(|action| (*action).to_owned()).collect(),
            children,
            ..Node::default()
        }
    }

    fn screen() -> Tree {
        let mut offstage = node("Button", None, Some("Gone"), &["press"], Vec::new());
        offstage.hidden = true;
        let children = vec![
            node("Button", Some("send"), Some("Send"), &["press"], Vec::new()),
            node("Button", Some("send"), Some("Send all"), &["press"], Vec::new()),
            node("GenericContainer", None, None, &["press"], Vec::new()),
            node("GenericContainer", None, None, &["press"], Vec::new()),
            node("TextInput", None, Some("Name"), &[], Vec::new()),
            node("Label", None, Some("Inbox"), &["focus"], Vec::new()),
            offstage,
        ];
        Tree {
            nodes: vec![node("Window", None, None, &["focus"], vec![node("List", Some("inbox"), None, &[], children)])],
        }
    }

    #[test]
    fn it_finds_shared_ids_and_controls_without_one_once_over_screens() {
        let walk = Walk::default();
        walk.check(&screen(), "at the start");
        walk.check(&screen(), "later");
        let found = walk.found();
        assert_eq!(found.screens, 2);
        let mut told = Vec::new();
        tell(&found, &mut told).unwrap();
        assert_eq!(
            String::from_utf8(told).unwrap(),
            "duplicate id #send: 2 nodes (Button \"Send\", Button \"Send all\"), at the start\n\
             no id: GenericContainer in #inbox × 2, at the start\n\
             no id: TextInput \"Name\" in #inbox, at the start\n\
             1 duplicate id, 3 controls with no id (2 screens checked)\n"
        );
    }

    #[test]
    fn a_skip_file_leaves_its_nodes_out() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ids.skip");
        std::fs::write(&file, "// wrappers\ngenericcontainer in #inbox\n\n#send\ntextinput \"Name\"\n").unwrap();
        let walk = Walk::new(skips(&file).unwrap());
        walk.check(&screen(), "on the screen");
        let found = walk.found();
        assert!(found.duplicates.is_empty(), "{:?}", found.duplicates);
        assert!(found.missing.is_empty(), "{:?}", found.missing);
        assert!(found.skipped > 0);

        std::fs::write(&file, "button\n[\n").unwrap();
        let problem = skips(&file).unwrap_err().to_string();
        assert!(problem.contains("ids.skip:2:"), "{problem}");
    }

    #[test]
    fn it_reads_the_screen_from_an_app() {
        let fake = Fake::start(|_| Reply::json(200, crate::fake::tree()));
        let walk = Walk::default();
        walk.see(&Client::new(fake.port, "t"), "on the screen");
        let found = walk.found();
        assert_eq!((found.screens, found.unread), (1, 0));
        // The fake's two list rows take a press and have no id.
        assert!(found.missing.iter().any(|missing| missing.role == "ListItem"), "{:?}", found.missing);
    }
}
