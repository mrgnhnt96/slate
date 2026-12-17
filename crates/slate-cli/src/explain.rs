//! `slate explain`: what a name slate prints or reads means. Exit codes,
//! the server's error codes, a report's statuses, slate.toml's keys,
//! `[env.<name>]`'s keys, permissions and their states, needs, and every
//! step and `.slate` line (from [`slate::registry`]). Tests hold each list
//! to the code and the docs it comes from.

use serde::Serialize;
use slate::registry;

use crate::report::{Code, Exit};

#[derive(Debug, clap::Args)]
pub struct ExplainArgs {
    /// A name (3, no_node, app.size, --size, env.<name>.reinstall, fresh-install, long_press) or words to look for
    /// in every topic. Every topic's name when left out.
    #[arg(value_name = "TOPIC")]
    pub words: Vec<String>,
    /// Print the topics found as a JSON list.
    #[arg(long)]
    pub json: bool,
}

/// What a topic is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// What `slate` exits with.
    ExitCode,
    /// An app server's error `code` (docs/protocol.md#errors).
    ErrorCode,
    /// A test's or a step's status in a run report.
    Status,
    /// A key of slate.toml or slate.local.toml, and the flag that sets it.
    Setting,
    /// A key of an `[env.<name>]` table.
    EnvKey,
    /// A permission an environment sets.
    Permission,
    /// A state a permission can be in.
    State,
    /// A test's needs, an environment's provides.
    Need,
    /// A step or `.slate` line.
    Step,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::ExitCode,
        Kind::ErrorCode,
        Kind::Status,
        Kind::Setting,
        Kind::EnvKey,
        Kind::Permission,
        Kind::State,
        Kind::Need,
        Kind::Step,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::ExitCode => "exit code",
            Kind::ErrorCode => "error code",
            Kind::Status => "status",
            Kind::Setting => "setting",
            Kind::EnvKey => "env key",
            Kind::Permission => "permission",
            Kind::State => "permission state",
            Kind::Need => "need",
            Kind::Step => "step",
        }
    }

    fn plural(self) -> &'static str {
        match self {
            Kind::ExitCode => "Exit codes",
            Kind::ErrorCode => "Error codes (an app server's)",
            Kind::Status => "Statuses (a run report's)",
            Kind::Setting => "Settings (slate.toml)",
            Kind::EnvKey => "Environment keys ([env.<name>])",
            Kind::Permission => "Permissions",
            Kind::State => "Permission states",
            Kind::Need => "Needs",
            Kind::Step => "Steps and .slate lines (slate steps has them in full)",
        }
    }
}

/// One thing `slate explain` explains.
#[derive(Clone, Debug, Serialize)]
pub struct Topic {
    pub name: String,
    pub kind: Kind,
    /// Other names it's found by, such as a setting's flag.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub summary: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub example: String,
    /// Where to read more: a command, or a page and its section.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub see: Vec<String>,
}

impl Topic {
    fn named(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name) || self.aliases.iter().any(|alias| alias.eq_ignore_ascii_case(name))
    }

    fn has_all(&self, words: &[String]) -> bool {
        let text =
            [self.name.as_str(), &self.aliases.join(" "), &self.summary, &self.detail, &self.example, self.kind.name()]
                .join("\n")
                .to_lowercase();
        words.iter().all(|word| text.contains(&word.to_lowercase()))
    }

    /// The topic as `slate explain` prints it.
    pub fn text(&self) -> String {
        let mut text = format!("{} ({})", self.name, self.kind.name());
        if !self.aliases.is_empty() {
            text.push_str(&format!(", also {}", self.aliases.join(", ")));
        }
        text.push_str(&format!("\n  {}", self.summary));
        if !self.detail.is_empty() {
            text.push_str(&format!("\n  {}", self.detail.replace('\n', "\n  ")));
        }
        if !self.example.is_empty() {
            text.push_str(&format!("\n  example:\n    {}", self.example.replace('\n', "\n    ")));
        }
        if !self.see.is_empty() {
            text.push_str(&format!("\n  see: {}", self.see.join("; ")));
        }
        text
    }
}

/// Every topic, in [`Kind::ALL`]'s order.
pub fn topics() -> Vec<Topic> {
    let mut topics: Vec<Topic> = CODES.into_iter().map(exit_code).collect();
    topics.extend(ERRORS.iter().map(error_code));
    topics.extend(FIXED.iter().map(Fixed::topic));
    topics.extend(registry::ENTRIES.iter().map(step));
    topics.sort_by_key(|topic| Kind::ALL.iter().position(|kind| *kind == topic.kind));
    topics
}

/// The topics named `words` (a name or alias, any case) or, when none is,
/// those with every one of the words in them.
pub fn find(words: &[String]) -> Vec<Topic> {
    let all = topics();
    if words.is_empty() {
        return all;
    }
    let name = words.join(" ");
    let named: Vec<Topic> = all.iter().filter(|topic| topic.named(&name)).cloned().collect();
    if !named.is_empty() {
        return named;
    }
    all.into_iter().filter(|topic| topic.has_all(words)).collect()
}

/// `slate explain`: one topic in full, a list when the words find several,
/// every topic's name with no words. Nothing found is exit 2; `--json`
/// still prints the empty list.
pub fn explain(args: &ExplainArgs) -> Result<Code, Exit> {
    let found = find(&args.words);
    if args.json {
        println!("{}", serde_json::to_string_pretty(&found).expect("a topic is JSON"));
    } else if args.words.is_empty() {
        println!("{}", index(&found));
    } else if found.len() <= 3 {
        let text: Vec<String> = found.iter().map(Topic::text).collect();
        if !text.is_empty() {
            println!("{}", text.join("\n\n"));
        }
    } else {
        for topic in &found {
            println!("{:<28} {:<16} {}", topic.name, topic.kind.name(), topic.summary);
        }
        println!("\n{} topics; slate explain <name> says one in full", found.len());
    }
    if found.is_empty() {
        return Err(Exit::parse(format!(
            "nothing is named or says {}; slate explain with no words lists every topic",
            args.words.iter().map(|word| format!("{word:?}")).collect::<Vec<_>>().join(" and ")
        )));
    }
    Ok(Code::Pass)
}

/// Every topic's name, a paragraph a kind.
fn index(topics: &[Topic]) -> String {
    let mut text = Vec::new();
    for kind in Kind::ALL {
        let names: Vec<&str> =
            topics.iter().filter(|topic| topic.kind == kind).map(|topic| topic.name.as_str()).collect();
        text.push(format!("{}:\n{}", kind.plural(), wrap(&names, 100)));
    }
    text.push("slate explain <name> says one in full; slate explain <words> finds every topic with them in".into());
    text.join("\n\n")
}

fn wrap(names: &[&str], width: usize) -> String {
    let mut lines = vec![String::from(" ")];
    for name in names {
        let line = lines.last_mut().expect("there's a line");
        if line.len() + name.len() + 1 > width && line.len() > 1 {
            lines.push(format!("  {name}"));
        } else {
            line.push(' ');
            line.push_str(name);
        }
    }
    lines.join("\n")
}

/// Every exit code, in order. [`exit_code`]'s match says each one, and a
/// test holds the list to the README's table.
const CODES: [Code; 5] = [Code::Pass, Code::Failed, Code::Parse, Code::Connect, Code::Config];

fn exit_code(code: Code) -> Topic {
    let (word, summary, detail) = match code {
        Code::Pass => ("pass", "Everything passed, or the command did what it was asked.", ""),
        Code::Failed => (
            "failed",
            "A test failed: the app wasn't as a step said.",
            "A check that didn't hold, a node that isn't there, a wait that ran out, a node that's disabled, out of \
             view or ambiguous. The run's report.json has each failed test's step, its problem, and expected and \
             actual when the step said them. slate doctor exits 1 when it finds anything.",
        ),
        Code::Parse => (
            "parse",
            "A steps file, a .slate file or the command line doesn't read.",
            "Nothing played. The message names the file, line and column. slate check <files> checks test files \
             without running them; slate check --json gives each problem with its line. Also a run whose --tags, \
             --exclude-tags or -t leave no test, and a slate steps, explain or skill that finds nothing.",
        ),
        Code::Connect => (
            "connect",
            "slate couldn't launch, connect to or keep reaching the app, or a test had an error.",
            "An error is slate not getting to test, where a failure (1) is the app not being as the test said: the \
             app didn't launch or stopped answering, its server doesn't do a step, a file couldn't be written. \
             slate health says whether each instance and connection answers. An environment's setup that can't \
             reach the device or the app exits 3 too.",
        ),
        Code::Config => (
            "config",
            "The options, slate.toml or a saved connection aren't right.",
            "Such as --video mp4 without ffmpeg, a variable with no value, an unknown key in slate.toml, an \
             [env.<name>] this device and app can't have, or a build whose download fails its check. slate config \
             prints every setting and where it came from.",
        ),
    };
    let number = (code as u8).to_string();
    Topic {
        name: number.clone(),
        kind: Kind::ExitCode,
        aliases: vec![format!("exit {number}"), format!("exit code {number}"), word.to_string()],
        summary: summary.into(),
        detail: detail.into(),
        example: String::new(),
        see: vec!["README.md, Run reports".into()],
    }
}

/// An app server's error: its HTTP status, `code`, cause and fix as
/// docs/protocol.md has them, and whether a step that gets it fails (else
/// it's an error).
struct ServerError {
    status: u16,
    code: &'static str,
    fails: bool,
    cause: &'static str,
    fix: &'static str,
}

const ERRORS: &[ServerError] = &[
    ServerError {
        status: 400,
        code: "bad_request",
        fails: false,
        cause: "The body isn't JSON, a field is unknown or wrong, or the act form is a step that has its own \
                endpoint. The message names the field.",
        fix: "Fix the request. If the field is new, the server is older than the client.",
    },
    ServerError {
        status: 401,
        code: "unauthorized",
        fails: false,
        cause: "No Authorization header, or the wrong token.",
        fix: "Send the token the app was launched with, or the one a debug build printed in its serving line. \
              slate connect again when the app was relaunched.",
    },
    ServerError {
        status: 403,
        code: "forbidden",
        fails: false,
        cause: "The Host isn't loopback, or the request has an Origin.",
        fix: "Request 127.0.0.1 without an Origin header.",
    },
    ServerError {
        status: 404,
        code: "no_endpoint",
        fails: false,
        cause: "No such path, or the wrong method for it.",
        fix: "Use an endpoint docs/protocol.md has.",
    },
    ServerError {
        status: 404,
        code: "no_node",
        fails: true,
        cause: "The target matches no node.",
        fix: "Wait for it (wait for <node> within 5s), or read the tree (slate tree --to <name> --select '<selector>') \
              to see what is there.",
    },
    ServerError {
        status: 404,
        code: "no_window",
        fails: false,
        cause: "No open window has the title or id a ?window= or a close_window names. The message lists the open \
                windows.",
        fix: "Wait for it (wait for window \"<title>\"), or name one the message lists.",
    },
    ServerError {
        status: 408,
        code: "timeout",
        fails: true,
        cause: "A wait ran out, or a permission's prompt wasn't answered in time.",
        fix: "Wait longer, check the target, or answer the prompt (tap os \"Allow\").",
    },
    ServerError {
        status: 409,
        code: "ambiguous",
        fails: true,
        cause: "The target matches several nodes, or a window's title is several windows'. The message lists them.",
        fix: "Add a role, label or id to the selector, or pick one (first, nth 2); name the window by its id.",
    },
    ServerError {
        status: 409,
        code: "stale",
        fails: true,
        cause: "The ref is from an older tree and the server can't vouch for it.",
        fix: "Read the tree and pick again. slate does this once by itself for a selector.",
    },
    ServerError { status: 413, code: "too_large", fails: false, cause: "The body is over 1 MiB.", fix: "Send less." },
    ServerError {
        status: 422,
        code: "no_action",
        fails: true,
        cause: "The node doesn't have that action.",
        fix: "Check its actions in the tree. A click at its middle may work where a press doesn't. On a phone \
              connection the gesture goes to the OS instead (like a finger).",
    },
    ServerError {
        status: 422,
        code: "disabled",
        fails: true,
        cause: "The node is disabled.",
        fix: "Wait for it to be enabled (wait for <node> is enabled).",
    },
    ServerError {
        status: 422,
        code: "out_of_view",
        fails: true,
        cause: "The node's middle is outside the window or scrolled out of a scroll area.",
        fix: "Scroll to it first (scroll until <node>).",
    },
    ServerError {
        status: 422,
        code: "no_overlay",
        fails: false,
        cause: "POST /overlay on an app that has no Overlay to draw in, such as one without a WidgetsApp.",
        fix: "Build the app with a MaterialApp, CupertinoApp or WidgetsApp.",
    },
    ServerError {
        status: 422,
        code: "failed",
        fails: true,
        cause: "The app turned the action down, such as a menu item that's disabled or not there, or couldn't ask \
                for a permission. The message says why.",
        fix: "Read the message.",
    },
    ServerError {
        status: 501,
        code: "unsupported",
        fails: false,
        cause: "This server doesn't do that act form, can't take a shot, or runs where there are no permissions to \
                read.",
        fix: "Check act in GET /info (slate drive --to checks it before playing). On a phone connection a gesture \
              goes to the OS instead.",
    },
    ServerError {
        status: 500,
        code: "internal",
        fails: false,
        cause: "The server failed.",
        fix: "Report it with the message.",
    },
];

fn error_code(error: &ServerError) -> Topic {
    let counts = if error.fails {
        "A step that gets it fails the test (exit 1)."
    } else {
        "A step that gets it is an error in the test (exit 3)."
    };
    Topic {
        name: error.code.into(),
        kind: Kind::ErrorCode,
        aliases: vec![error.code.replace('_', "-"), format!("{} {}", error.status, error.code)],
        summary: error.cause.into(),
        detail: format!("HTTP {}. Fix: {}\n{counts}", error.status, error.fix),
        example: format!("{{ \"error\": {{ \"code\": \"{}\", \"message\": \"…\" }} }}", error.code),
        see: vec!["docs/protocol.md, Errors".into()],
    }
}

fn step(entry: &registry::Entry) -> Topic {
    let mut detail: Vec<String> = entry.slate.iter().map(|form| format!(".slate: {form}")).collect();
    detail.extend(entry.json.iter().map(|form| format!("steps: {form}")));
    let runs: Vec<&str> = entry.runs.iter().map(|runs| runs.key()).collect();
    detail.push(format!("runs on: {}", runs.join(", ")));
    if !entry.note.is_empty() {
        detail.push(entry.note.into());
    }
    Topic {
        name: entry.name.into(),
        kind: Kind::Step,
        aliases: Vec::new(),
        summary: entry.summary.into(),
        detail: detail.join("\n"),
        example: entry.example.into(),
        see: vec![format!("slate steps {}", entry.name)],
    }
}

/// A topic written out here.
struct Fixed {
    kind: Kind,
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    detail: &'static str,
    example: &'static str,
    see: &'static str,
}

impl Fixed {
    fn topic(&self) -> Topic {
        Topic {
            name: self.name.into(),
            kind: self.kind,
            aliases: self.aliases.iter().map(|alias| alias.to_string()).collect(),
            summary: self.summary.into(),
            detail: self.detail.into(),
            example: self.example.into(),
            see: if self.see.is_empty() { Vec::new() } else { vec![self.see.into()] },
        }
    }
}

const PROJECT: &str = "README.md, A project file, app instances and parallel runs";
const LOOK: &str = "docs/time-and-look.md";
const ENVS: &str = "docs/environments.md";

const fn setting(
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    detail: &'static str,
    example: &'static str,
    see: &'static str,
) -> Fixed {
    Fixed { kind: Kind::Setting, name, aliases, summary, detail, example, see }
}

const fn of(
    kind: Kind,
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    detail: &'static str,
    example: &'static str,
) -> Fixed {
    let see = match kind {
        Kind::Status => "README.md, Run reports",
        _ => ENVS,
    };
    Fixed { kind, name, aliases, summary, detail, example, see }
}

const FIXED: &[Fixed] = &[
    of(Kind::Status, "passed", &[], "Every step of the test played and every check held.", "", ""),
    of(
        Kind::Status,
        "failed",
        &["failure"],
        "The app wasn't as a step said: a failure, which the run exits 1 for.",
        "report.json has the step, its problem, and expected and actual when the step said them. junit.xml writes it \
         as <failure>.",
        "",
    ),
    of(
        Kind::Status,
        "error",
        &[],
        "slate couldn't play a step: an infrastructure error, which the run exits 3 for.",
        "The app didn't launch or stopped answering, its server doesn't do the step, a file couldn't be written. \
         junit.xml writes it as <error>.",
        "",
    ),
    of(
        Kind::Status,
        "skipped",
        &["skip"],
        "Not played.",
        "A step after one that failed; a test whose needs the run's environment doesn't provide (skipped: needs \
         camera-unasked, which env first-launch doesn't provide); the tests after a stop at a breakpoint.",
        "",
    ),
    setting(
        "slate.toml",
        &["project file", "config"],
        "The project file: what a run of the project needs, so the command line doesn't have to.",
        "slate reads --config, or the nearest slate.toml in the current folder or above, and a slate.toml in a test \
         file's own folder. Each setting comes from the first of: the command's flag, a .slate file's app block, the \
         project file, the test folder's file. Tables: [app], [timeouts], [seed], [run], [vars.<name>], \
         [env.<name>]. An unknown key is an error (exit 4). slate config prints every setting and where it came from.",
        "[app]\npath = \"target/debug/my-app\"\nsize = \"1280x820\"",
        PROJECT,
    ),
    setting(
        "slate.local.toml",
        &["local file"],
        "One person's values for the variables slate.toml declares, and their own [env.<name>] devices and builds.",
        "Beside slate.toml (or in the current folder when there's none), kept out of git: slate warns when git \
         doesn't ignore it. It only fills in variables and environments slate.toml declares; a key in its \
         [env.<name>] wins over slate.toml's.",
        "[vars]\nuser = \"morgan\"",
        PROJECT,
    ),
    setting(
        "app.path",
        &["--", "app"],
        "The app to launch: a path from slate.toml's folder, a bare name looked up on the PATH, or an https URL.",
        "A URL is fetched into $SLATE_HOME/builds and checked (docs/environments.md, A build from a URL). On the \
         command line the app and its arguments go after --.",
        "[app]\npath = \"target/debug/my-app\"",
        PROJECT,
    ),
    setting(
        "app.args",
        &[],
        "The app's arguments.",
        "Each takes ${name} variables, and ${data} (the instance's data folder), ${port} and ${slot}.",
        "[app]\nargs = [\"--data\", \"${data}\"]",
        PROJECT,
    ),
    setting(
        "app.size",
        &["--size", "size"],
        "The window size in points, WIDTHxHEIGHT. The app's own size when left out.",
        "",
        "[app]\nsize = \"1280x820\"",
        PROJECT,
    ),
    setting(
        "app.port",
        &["--port", "port"],
        "The first port to try for the app's server; the next free one when it's taken.",
        "",
        "[app]\nport = 7600",
        PROJECT,
    ),
    setting(
        "app.shown",
        &["--shown", "shown"],
        "Show the window. The app runs hidden under SLATE=1 unless it's true.",
        "",
        "[app]\nshown = false",
        PROJECT,
    ),
    setting(
        "app.reuse",
        &["reuse", "--fresh"],
        "Keep the app's instances running after a run, and reuse them while they answer.",
        "Only an instance launched the same way is reused: the same app, arguments, environment, size, shown, time \
         and look, and seed. One with other settings is left running and named (size was 800x600, now 1024x768), \
         and a fresh one launched. --fresh launches new ones anyway; slate cleanup quits the ones no run is using.",
        "[app]\nreuse = true",
        PROJECT,
    ),
    setting(
        "app.env",
        &[],
        "Environment variables for the app.",
        "Values take ${name} variables, ${data}, ${port} and ${slot}.",
        "[app]\nenv = { MODE = \"test\" }",
        PROJECT,
    ),
    setting(
        "app.time",
        &["--time", "time"],
        "Fix the app's clock: a date and time without an offset.",
        "The app gets SLATE_TIME. A GPUI app reads slate::clock::now(), a Flutter app package:clock's clock.",
        "[app]\ntime = 2026-03-14T09:26:00",
        LOOK,
    ),
    setting(
        "app.zone",
        &["--zone", "zone"],
        "The app's time zone: Europe/Berlin, UTC.",
        "The app gets SLATE_ZONE, and TZ on a Mac and an iOS device.",
        "[app]\nzone = \"Europe/Berlin\"",
        LOOK,
    ),
    setting(
        "app.appearance",
        &["--appearance", "appearance"],
        "light or dark.",
        "The app gets SLATE_APPEARANCE.",
        "[app]\nappearance = \"dark\"",
        LOOK,
    ),
    setting(
        "app.accent",
        &["--accent", "accent"],
        "The accent colour, #rrggbb.",
        "The app gets SLATE_ACCENT.",
        "[app]\naccent = \"#1e88e5\"",
        LOOK,
    ),
    setting(
        "app.text_size",
        &["--text-size", "text_size", "text size"],
        "How large text is, a scale from 0.5 to 3.",
        "The app gets SLATE_TEXT_SIZE.",
        "[app]\ntext_size = 1.5",
        LOOK,
    ),
    setting(
        "app.locale",
        &["--locale", "locale"],
        "The app's language: de-DE, fr, ar-EG.",
        "The app gets SLATE_LOCALE.",
        "[app]\nlocale = \"de-DE\"",
        LOOK,
    ),
    setting(
        "timeouts.launch",
        &["--launch-timeout"],
        "Milliseconds the app's server gets to answer once launched. 30000 when left out.",
        "",
        "[timeouts]\nlaunch = 30000",
        PROJECT,
    ),
    setting(
        "timeouts.wait",
        &["--wait"],
        "Milliseconds from launching to the first step (or a shot), for the app to load. 1000 when left out.",
        "",
        "[timeouts]\nwait = 1000",
        PROJECT,
    ),
    setting(
        "timeouts.test",
        &["--timeout"],
        "Milliseconds each test of an app launched after -- gets, past the wait and its own waits. 30000 when left \
         out.",
        "",
        "[timeouts]\ntest = 30000",
        PROJECT,
    ),
    setting(
        "timeouts.settle",
        &[],
        "Milliseconds a step that acts waits for the app to be idle after it. 2000 when left out.",
        "The wait never fails the step: when the app is still busy, the next step plays and the test gets a warning \
         naming what was busy. A test that has to wait longer says wait for idle within 10s.",
        "[timeouts]\nsettle = 2000",
        "README.md, Settle after every step",
    ),
    setting(
        "seed.dir",
        &["seed"],
        "A folder copied into each instance's own data folder, ${data}, before it launches.",
        "Cloned copy-on-write on an APFS disk, so a large seed is ready almost at once.",
        "[seed]\ndir = \"fixtures/data\"",
        PROJECT,
    ),
    setting(
        "seed.instance",
        &["golden instance"],
        "Seed from a golden instance's data folder instead of a dir: the id slate up printed.",
        "Set the app up once by hand in an instance, quit it with slate cleanup, and put its id here. slate refuses \
         while the golden instance runs, and refuses to seed an instance from itself.",
        "[seed]\ninstance = \"hello-1f2e3d4c5b-0\"",
        PROJECT,
    ),
    setting(
        "seed.copy",
        &[],
        "When the seed is copied: \"each\" (before each launch, the default) or \"once\" (the first time only).",
        "",
        "[seed]\ncopy = \"each\"",
        PROJECT,
    ),
    setting(
        "run.shots",
        &["--shots", "shots"],
        "When slate shoots the app by itself: \"failure\" (the default), \"every\" or \"never\".",
        "Into <out>/captures/<test>-failure.png or <test>-end.png.",
        "[run]\nshots = \"failure\"",
        "README.md, Run reports",
    ),
    setting(
        "run.record",
        &["--record", "record"],
        "Record each test as captures/<test>.gif or .mp4.",
        "",
        "[run]\nrecord = false",
        "README.md, Run reports",
    ),
    setting(
        "run.video",
        &["--video", "video"],
        "How recordings are saved: \"auto\" (the default), \"gif\" or \"mp4\". MP4 needs ffmpeg on the PATH.",
        "",
        "[run]\nvideo = \"auto\"",
        "README.md, Run reports",
    ),
    setting(
        "run.parallel",
        &["--parallel", "parallel"],
        "Play the tests across this many hidden instances, from one queue, as one run. At most 10.",
        "Each instance is leased while a run drives it, so two runs at once never share one. --env refuses more \
         than 1.",
        "[run]\nparallel = 2",
        PROJECT,
    ),
    setting(
        "run.settle",
        &["settle"],
        "Whether each step that acts waits for the app to be idle after it. true when left out.",
        "In a test, settle off and settle on turn it off and on for the lines after.",
        "[run]\nsettle = true",
        "README.md, Settle after every step",
    ),
    setting(
        "vars.<name>",
        &["--var", "var", "variable", "vars"],
        "A variable the project declares, used as ${name} in steps files, .slate files and the app's arguments and \
         environment.",
        "Its value comes from the first of --var name=value, slate.local.toml's [vars], its environment variable \
         (SLATE_VAR_<NAME>, or the one env names), then default. One with no value is an error (exit 4).",
        "[vars.user]\ndescription = \"The test account\"\ndefault = \"ada\"",
        PROJECT,
    ),
    setting(
        "vars.<name>.description",
        &[],
        "What the variable is for, said when it has no value.",
        "",
        "[vars.user]\ndescription = \"The test account\"",
        PROJECT,
    ),
    setting(
        "vars.<name>.default",
        &[],
        "The value when nothing else gives one.",
        "",
        "[vars.user]\ndefault = \"ada\"",
        PROJECT,
    ),
    setting(
        "vars.<name>.secret",
        &["secret"],
        "Never print the value: it's *** in everything slate prints and saves in the reports.",
        "",
        "[vars.password]\nsecret = true",
        PROJECT,
    ),
    setting(
        "vars.<name>.env",
        &[],
        "The environment variable that fills it, in place of SLATE_VAR_<NAME>.",
        "",
        "[vars.password]\nenv = \"TEST_PASSWORD\"",
        PROJECT,
    ),
    setting(
        "env.<name>",
        &["--env", "env", "environment"],
        "A named test environment: the device, the app's build and its permissions, set up before the first test.",
        "slate drive --env <name> connects to the device, installs the build when needed, puts each permission in \
         its state and stops before the first test when it can't. Its name is letters, digits, - and _.",
        "[env.first-launch]\ndevice = { simulator = \"iPhone 16\" }\napp = \"com.example.app\"\npermissions = { \
         camera = \"not-asked\" }",
        ENVS,
    ),
    of(
        Kind::EnvKey,
        "env.<name>.device",
        &["device"],
        "The device the run uses. Required.",
        "One of { android = \"<serial>\" }, { simulator = \"<udid or name>\" }, { ios = \"<udid>\" } or { mac = \
         true }. slate doesn't boot a simulator or start an emulator: one that isn't running stops the run.",
        "device = { android = \"emulator-5554\" }",
    ),
    of(
        Kind::EnvKey,
        "env.<name>.app",
        &[],
        "The app's package (Android) or bundle id (iOS, Mac). Required.",
        "",
        "app = \"com.example.app\"",
    ),
    of(
        Kind::EnvKey,
        "env.<name>.build",
        &["build"],
        "The build to install, from the file's folder, or an https URL to fetch it from. Left out, the device must \
         have the app.",
        "Installed when the device doesn't have the app or has another build (told by its SHA-256). Installing over \
         the app keeps its data. On the Mac, the app to launch. A URL may pin its hash: #sha256=<hex> at its end.",
        "build = \"build/ios/iphonesimulator/Runner.app\"",
    ),
    of(
        Kind::EnvKey,
        "env.<name>.permissions",
        &["permissions"],
        "Each permission and the state it has to be in. One left out is neither read nor changed.",
        "Names: camera, microphone, photos, location, notifications, contacts, calendar, bluetooth. States: \
         not-asked, granted, denied, provisional, limited. An unknown name or state is an error when the file is \
         read.",
        "permissions = { camera = \"not-asked\", notifications = \"granted\" }",
    ),
    of(
        Kind::EnvKey,
        "env.<name>.reinstall",
        &["reinstall", "if-needed"],
        "\"never\" (the default) or \"if-needed\": may slate delete the app and install it again to reach a state.",
        "A reinstall takes every permission back to not-asked. It's the last resort, done once in setup. Never on \
         the Mac, and on a real iPhone only with build.",
        "reinstall = \"if-needed\"",
    ),
    of(
        Kind::EnvKey,
        "env.<name>.provides",
        &["provides"],
        "The needs this environment meets.",
        "A test that needs what the run's environment doesn't provide is skipped. Providing fresh-install takes \
         reinstall = \"if-needed\".",
        "provides = [\"fresh-install\", \"camera-unasked\"]",
    ),
    of(
        Kind::Permission,
        "camera",
        &[],
        "The camera.",
        "iOS NSCameraUsageDescription; Android android.permission.CAMERA; Mac Camera.",
        "",
    ),
    of(
        Kind::Permission,
        "microphone",
        &[],
        "The microphone.",
        "iOS NSMicrophoneUsageDescription; Android android.permission.RECORD_AUDIO; Mac Microphone.",
        "",
    ),
    of(
        Kind::Permission,
        "photos",
        &[],
        "The photo library.",
        "iOS NSPhotoLibraryUsageDescription; Android android.permission.READ_MEDIA_IMAGES from API 33, \
         READ_EXTERNAL_STORAGE below; Mac Photos. The only one that can be limited.",
        "",
    ),
    of(
        Kind::Permission,
        "location",
        &[],
        "Location while the app is in use, precise on Android.",
        "iOS NSLocationWhenInUseUsageDescription; Android android.permission.ACCESS_FINE_LOCATION; not on the Mac.",
        "",
    ),
    of(
        Kind::Permission,
        "notifications",
        &[],
        "Notifications.",
        "iOS asks no usage key; Android android.permission.POST_NOTIFICATIONS from API 33; not on the Mac. The only \
         one that can be provisional.",
        "",
    ),
    of(
        Kind::Permission,
        "contacts",
        &[],
        "The contacts.",
        "iOS NSContactsUsageDescription; Android android.permission.READ_CONTACTS; Mac AddressBook.",
        "",
    ),
    of(
        Kind::Permission,
        "calendar",
        &[],
        "The calendar.",
        "iOS NSCalendarsFullAccessUsageDescription from iOS 17, NSCalendarsUsageDescription below; Android \
         android.permission.READ_CALENDAR; Mac Calendar.",
        "",
    ),
    of(
        Kind::Permission,
        "bluetooth",
        &[],
        "Bluetooth.",
        "iOS NSBluetoothAlwaysUsageDescription; Android android.permission.BLUETOOTH_CONNECT from API 31; Mac \
         BluetoothAlways.",
        "",
    ),
    of(
        Kind::State,
        "not-asked",
        &[],
        "The app has never asked. Its next request shows the OS's prompt.",
        "Android, iOS and the Mac. Reaching it from another state may take a reset, or a reinstall.",
        "",
    ),
    of(Kind::State, "granted", &[], "The user allowed it.", "Android and iOS.", ""),
    of(
        Kind::State,
        "denied",
        &[],
        "The user refused it for good: the app's next request answers denied without a prompt.",
        "Android and iOS.",
        "",
    ),
    of(
        Kind::State,
        "provisional",
        &[],
        "Notifications delivered quietly, without the user ever having been asked.",
        "iOS notifications only; anywhere else it's an error when the file is read.",
        "",
    ),
    of(
        Kind::State,
        "limited",
        &[],
        "Access to the photos the user picked, rather than the whole library.",
        "iOS photos only; anywhere else it's an error when the file is read.",
        "",
    ),
    of(
        Kind::Need,
        "needs",
        &["need", "provides"],
        "What a test needs from the run's environment; a test whose needs the environment doesn't all provide is \
         skipped.",
        "Written after the test's name and tags, before any for row in. A need is a name the project picks (letters, \
         digits, - and _); the environment lists the ones it meets in provides. A run without --env provides \
         nothing. --tags and --exclude-tags pick tests first; needs then skip some. A steps file (.json) has no \
         needs.",
        "test \"asks for the camera\" @scan needs fresh-install, camera-unasked {\n  tap #scan\n  tap os \"Allow\" \
         within 10s\n}",
    ),
    of(
        Kind::Need,
        "fresh-install",
        &[],
        "slate's own need: the app was installed afresh by this environment's setup and no test that needs it has \
         run since.",
        "An environment that provides it must have reinstall = \"if-needed\" and a device that can reinstall. A test \
         that needs it runs before the rest, and uses it up: a second one in the same run is skipped (skipped: needs \
         fresh-install, used up by \"…\"). The next run's setup installs afresh again.",
        "test \"first launch\" needs fresh-install {\n  tap os \"Allow\"\n}",
    ),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use clap::CommandFactory;

    use super::*;
    use crate::client::Failure;
    use crate::report::{Kind as ProblemKind, Problem};

    const PROTOCOL: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/protocol.md"));
    const README: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md"));
    const ENVIRONMENTS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/environments.md"));

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    /// The rows of the markdown table under `header`, each its cells.
    fn table(doc: &str, header: &str) -> Vec<Vec<String>> {
        let mut lines = doc.lines().skip_while(|line| !line.starts_with(header));
        assert!(lines.next().is_some(), "no table {header}");
        lines
            .skip(1)
            .take_while(|line| line.starts_with('|'))
            .map(|line| line.trim_matches('|').split(" | ").map(|cell| cell.trim().to_string()).collect())
            .collect()
    }

    fn code(cell: &str) -> String {
        cell.trim_matches('`').to_string()
    }

    #[test]
    fn every_exit_code_is_the_readmes() {
        let rows = table(README, "| Exit code | When |");
        let readme: Vec<String> = rows.iter().map(|row| code(&row[0])).collect();
        let ours: Vec<String> = CODES.iter().map(|code| (*code as u8).to_string()).collect();
        assert_eq!(ours, readme);
    }

    #[test]
    fn every_error_code_is_the_protocols() {
        let rows = table(PROTOCOL, "| Status | `code` | Cause | Fix |");
        let protocol: Vec<(u16, String)> =
            rows.iter().map(|row| (row[0].parse().expect("a status"), code(&row[1]))).collect();
        let ours: Vec<(u16, String)> = ERRORS.iter().map(|error| (error.status, error.code.to_string())).collect();
        assert_eq!(ours, protocol);
    }

    #[test]
    fn an_error_code_fails_the_test_as_a_run_reports_it() {
        for error in ERRORS {
            let failure =
                Failure::Server { status: error.status, code: error.code.into(), message: "the message".into() };
            let kind = Problem::from(failure).kind;
            let fails = kind == ProblemKind::Failure;
            assert_eq!(error.fails, fails, "{} says it {}", error.code, if error.fails { "fails" } else { "errs" });
        }
    }

    #[test]
    fn every_setting_example_reads_as_slate_toml() {
        for topic in topics().iter().filter(|topic| topic.kind == Kind::Setting && topic.name.contains('.')) {
            if topic.name.starts_with("slate.") {
                continue;
            }
            assert!(topic.example.starts_with('['), "{} has no table in its example", topic.name);
            crate::config::File::parse(&topic.example)
                .unwrap_or_else(|problem| panic!("{}'s example: {problem}", topic.name));
            let (table, key) = topic.name.rsplit_once('.').unwrap_or(("", &topic.name));
            if !topic.name.contains('<') {
                let header = format!("[{table}]");
                assert!(topic.example.starts_with(&header), "{}'s example isn't in {header}", topic.name);
                assert!(topic.example.contains(&format!("\n{key} =")), "{}'s example doesn't set {key}", topic.name);
            }
        }
    }

    #[test]
    fn every_env_key_example_reads_in_an_env_table() {
        for topic in topics().iter().filter(|topic| topic.kind == Kind::EnvKey) {
            let key = topic.name.rsplit('.').next().expect("a key");
            let mut table = String::from("[env.e]\n");
            if key != "device" {
                table.push_str("device = { android = \"emulator-5554\" }\n");
            }
            if key != "app" {
                table.push_str("app = \"com.example.app\"\n");
            }
            if key == "provides" {
                table.push_str("reinstall = \"if-needed\"\nbuild = \"app.apk\"\n");
            }
            table.push_str(&topic.example);
            crate::config::File::parse(&table).unwrap_or_else(|problem| panic!("{}'s example: {problem}", topic.name));
            assert!(topic.example.starts_with(&format!("{key} =")), "{}'s example doesn't set {key}", topic.name);
        }
    }

    /// Each key of the README's slate.toml, `[table]` and `key = ` lines,
    /// and the environments page's key table, has a topic.
    #[test]
    fn every_key_the_docs_show_has_a_topic() {
        let names: BTreeSet<String> = topics().into_iter().map(|topic| topic.name).collect();
        let start = README.find("```toml\n[app]").expect("the README's slate.toml");
        let block = &README[start..start + README[start..].find("\n```\n").expect("its end")];
        let mut section = String::new();
        for line in block.lines().skip(1) {
            let line = line.trim();
            if let Some(header) = line.strip_prefix('[') {
                section = header.split(']').next().expect("a table").to_string();
                if section.starts_with("vars.") {
                    section = "vars.<name>".into();
                }
            } else if let Some((key, _)) = line.split_once(" = ")
                && !line.starts_with('#')
            {
                let name = format!("{section}.{}", key.trim());
                assert!(names.contains(&name), "the README's slate.toml sets {name}, which slate explain hasn't");
            }
        }
        for row in table(ENVIRONMENTS, "| Key | Default | What it is |") {
            let name = format!("env.<name>.{}", code(&row[0]));
            assert!(names.contains(&name), "docs/environments.md has {name}, which slate explain hasn't");
        }
        for row in table(ENVIRONMENTS, "| State | Means | Where |") {
            assert!(names.contains(&code(&row[0])), "no topic for the state {}", row[0]);
        }
        for row in table(ENVIRONMENTS, "| Name | iOS `Info.plist` key |") {
            assert!(names.contains(&code(&row[0])), "no topic for the permission {}", row[0]);
        }
    }

    /// The env keys, permissions and states are what env.rs reads.
    #[test]
    fn env_topics_are_the_ones_slate_reads() {
        let of = |kind: Kind| -> BTreeSet<String> {
            topics().into_iter().filter(|topic| topic.kind == kind).map(|topic| topic.name).collect()
        };
        let permissions: BTreeSet<String> =
            crate::env::Permission::ALL.iter().map(|permission| permission.name().to_string()).collect();
        assert_eq!(of(Kind::Permission), permissions);
        let states: BTreeSet<String> = crate::env::State::ALL.iter().map(|state| state.name().to_string()).collect();
        assert_eq!(of(Kind::State), states);
        assert!(of(Kind::Need).contains(crate::env::FRESH_INSTALL));
    }

    /// Every flag a setting names is one some command takes.
    #[test]
    fn every_flag_a_topic_names_is_a_commands() {
        fn longs(command: &clap::Command, into: &mut BTreeSet<String>) {
            for arg in command.get_arguments() {
                if let Some(long) = arg.get_long() {
                    into.insert(format!("--{long}"));
                }
            }
            for sub in command.get_subcommands() {
                longs(sub, into);
            }
        }
        let mut flags = BTreeSet::new();
        longs(&crate::Cli::command(), &mut flags);
        for topic in topics() {
            for alias in topic.aliases.iter().filter(|alias| alias.starts_with("--") && alias.len() > 2) {
                assert!(flags.contains(alias), "{} names {alias}, which no command takes", topic.name);
            }
        }
    }

    #[test]
    fn every_step_is_a_topic() {
        let names: BTreeSet<String> =
            topics().into_iter().filter(|topic| topic.kind == Kind::Step).map(|topic| topic.name).collect();
        let entries: BTreeSet<String> = registry::ENTRIES.iter().map(|entry| entry.name.to_string()).collect();
        assert_eq!(names, entries);
    }

    #[test]
    fn a_name_or_alias_finds_its_topic_in_any_case() {
        let names = |words: &str| -> Vec<(String, Kind)> {
            find(&super::tests::words(words)).into_iter().map(|topic| (topic.name, topic.kind)).collect()
        };
        assert_eq!(names("NO_NODE"), [("no_node".to_string(), Kind::ErrorCode)]);
        assert_eq!(names("no-node"), [("no_node".to_string(), Kind::ErrorCode)]);
        assert_eq!(names("3"), [("3".to_string(), Kind::ExitCode)]);
        assert_eq!(names("exit 4"), [("4".to_string(), Kind::ExitCode)]);
        assert_eq!(names("--size"), [("app.size".to_string(), Kind::Setting)]);
        assert_eq!(names("fresh-install"), [("fresh-install".to_string(), Kind::Need)]);
        // A name that's two things says both.
        let failed = names("failed");
        assert!(failed.contains(&("1".to_string(), Kind::ExitCode)), "{failed:?}");
        assert!(failed.contains(&("failed".to_string(), Kind::Status)), "{failed:?}");
        assert!(failed.contains(&("failed".to_string(), Kind::ErrorCode)), "{failed:?}");
    }

    #[test]
    fn words_find_every_topic_with_all_of_them() {
        let found = find(&words("seed golden"));
        assert!(found.iter().any(|topic| topic.name == "seed.instance"), "{found:?}");
        assert!(found.iter().all(|topic| topic.has_all(&words("seed golden"))));
        assert!(find(&words("zzz nothing")).is_empty());
    }

    #[test]
    fn every_topic_has_a_unique_name_in_its_kind_and_says_something() {
        let mut seen = BTreeSet::new();
        for topic in topics() {
            assert!(seen.insert((topic.kind, topic.name.clone())), "{} twice", topic.name);
            assert!(!topic.summary.is_empty(), "{} says nothing", topic.name);
            assert!(!topic.text().is_empty());
        }
    }

    #[test]
    fn nothing_found_exits_2() {
        let args = ExplainArgs { words: words("zzz nothing"), json: true };
        let exit = explain(&args).expect_err("nothing is named zzz");
        assert_eq!(exit.code, Code::Parse);
    }

    #[test]
    fn json_is_a_list_of_topics() {
        let json = serde_json::to_value(find(&words("no_node"))).unwrap();
        assert_eq!(json[0]["name"], "no_node");
        assert_eq!(json[0]["kind"], "error-code");
        assert!(json[0]["detail"].as_str().unwrap().contains("exit 1"));
    }
}
