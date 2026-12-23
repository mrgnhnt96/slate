//! `slate`: launch a GPUI app hidden and screenshot or drive it, without its
//! window ever showing or taking focus. The app must call the `slate` crate.
//! Or connect to an app's built-in server (a Flutter app on a phone, a Mac
//! app) and read and drive it over `docs/protocol.md`.

mod bench;
mod builds;
mod changes;
mod client;
mod config;
mod connect;
mod debug;
mod doctor;
mod drawn;
mod drive;
mod env;
mod explain;
#[cfg(test)]
mod fake;
mod help;
mod install;
mod lang;
mod launch;
mod look;
mod overlay;
mod pick;
mod procs;
mod record;
mod record_test;
mod remote;
mod report;
mod rerun;
mod run;
mod shoot;
mod skill;
mod tell;
mod touch;
mod values;
mod visual;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use slate::Size;

use crate::record::Video;
use crate::report::{Code, Exit, Format};
use crate::run::Shots;

#[derive(Debug, Parser)]
#[command(
    name = "slate",
    version,
    disable_help_subcommand = true,
    about = "Screenshot and drive a GPUI app without its window showing or taking focus",
    after_help = "Exit codes: 0 everything passed, 1 a test failed, 2 a steps file or command line doesn't read, \
                  3 slate couldn't launch or reach the app, 4 the options or a config aren't right."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Launch the app hidden, capture its window, scale it to points and quit the app.
    ///
    /// Example: slate shoot --out shot.png --size 1280x820 -- target/debug/my-app --sample /tmp/s
    Shoot(ShootArgs),
    /// Launch the app hidden, play a steps file in it (keys, typing, clicks,
    /// scrolls, resizes, shots), save each shot as <out>/<name>.png in points
    /// and quit the app. Each steps file, and each test block of a .slate
    /// file, is a test; the run is told on stdout and in <out>/report.html,
    /// report.json and junit.xml.
    ///
    /// Example: slate drive --steps open-palette.json --out shots -- target/debug/my-app
    ///
    /// Example: slate drive --steps inbox.slate --tags smoke --out run
    ///
    /// With --to, plays them through a connected app's server instead, shoots
    /// the app when a test fails and can record it.
    ///
    /// Example: slate drive --steps login.json checkout.json --out run --to phone --record
    Drive(DriveArgs),
    /// Read steps files and .slate test files (or every .json and .slate in a
    /// folder) without an app, and say what's wrong with each. Exits 2 when
    /// one doesn't read.
    ///
    /// Example: slate check tests/
    Check(CheckArgs),
    /// List every step a steps file takes and every line a .slate file has: its syntax, an example and where it
    /// runs (gpui, flutter-android, flutter-ios, os for the touches a phone's OS sends). Words narrow the list
    /// to the steps with all of them in. Exits 2 when none has them.
    ///
    /// Example: slate steps long press
    ///
    /// Example: slate steps flutter-ios --json
    Steps(help::StepsArgs),
    /// Print slate's help, or a command's; with --json, the command, its arguments and its subcommands as one
    /// JSON object, for an agent to read.
    ///
    /// Example: slate help drive
    ///
    /// Example: slate help --json
    Help(help::HelpArgs),
    /// Say what a name means: an exit code, a server error code, a report status, a slate.toml key, an
    /// [env.<name>] key, a permission and its states, a need, or a step. Words list the names with all of them
    /// in; no words lists every name. Exits 2 when none matches.
    ///
    /// Example: slate explain no_node
    ///
    /// Example: slate explain app.reuse --json
    Explain(explain::ExplainArgs),
    /// Print the guide to slate for an agent, built into this slate: the loop from finding the app to a passing
    /// run, then a page a topic.
    ///
    /// Example: slate skill
    ///
    /// Example: slate skill tests
    ///
    /// Example: slate skill --path
    Skill(skill::SkillArgs),
    /// List what slate can do, grouped, with the commands that do it.
    ///
    /// Example: slate capabilities --json
    Capabilities(skill::CapabilitiesArgs),
    /// Write a block into the project's AGENTS.md and CLAUDE.md (each made when missing) that points agents at
    /// slate skill, steps and explain. A file whose slate block differs is left as it is, and the command exits
    /// 4, unless --force.
    ///
    /// Example: slate init-agents
    ///
    /// Example: slate init-agents --print
    InitAgents(skill::InitAgentsArgs),
    /// Launch an app with a token (or attach to one serving already), reach
    /// its built-in server and save the connection under a name.
    ///
    /// Example: slate connect --android com.example.app --as phone
    Connect(ConnectArgs),
    /// Drop a connection: remove its port forward and stop the app it launched.
    Disconnect(DisconnectArgs),
    /// Print the settings slate.toml, the flags and the environment give, and where each came from.
    /// Secrets are never printed.
    Config(launch::ConfigArgs),
    /// Launch the project's app hidden and keep it running, so runs reuse it.
    ///
    /// Example: slate up --count 3
    Up(launch::UpArgs),
    /// Check that slate's instances, or a connection's app (--to), answer.
    Health(launch::HealthArgs),
    /// Quit the app instances slate launched and left running.
    Cleanup(launch::CleanupArgs),
    /// List the processes slate started for the OS's touches (idb, adb, the
    /// idb_companion idb starts for a simulator, slate's injector on an
    /// Android device), or stop them all.
    ///
    /// Example: slate procs --clean
    Procs(procs::ProcsArgs),
    /// Quits a run's instance when the run ends without quitting it.
    #[command(hide = true)]
    WatchInstance(launch::WatchArgs),
    /// Print a connected app's accessibility tree as JSON, or the nodes a selector picks.
    ///
    /// Example: slate tree --select 'button in #toolbar'
    Tree(TreeArgs),
    /// Do one thing in a connected app: a step such as {"press": "send"} or
    /// {"type": "hi"}, or a form only the server has, such as
    /// {"set_text": {"node": "name", "text": "Ada"}}. Prints the answer.
    ///
    /// Example: slate act '{"press": {"select": "row in #inbox first"}}'
    Act(ActArgs),
    /// Save a PNG of a connected app's window, in points.
    ///
    /// Example: slate shot --out now.png --to phone
    Shot(ShotArgs),
    /// Launch a GPUI app shown, with an overlay that outlines the node under
    /// the pointer and shows the selector a test would use for it, its role,
    /// label and states. A click copies the selector; an option-click uses
    /// the app. Connected as --as while it runs. With --to, pick in a
    /// connected phone app instead: a touch shows, lifting copies.
    ///
    /// Example: slate pick -- target/debug/my-app
    ///
    /// Example: slate pick --to phone
    Pick(pick::PickArgs),
    /// Launch a GPUI app shown, with pick's overlay, and write what's done
    /// in it as a test in a .slate file: each click, run of typing, key,
    /// scroll and drag a line naming the node it was on, and an
    /// option-click a check of what the node shows or its state. The file
    /// is rewritten as each line comes; quit the app to stop. With --to,
    /// record in a connected phone app: taps, long presses, drags, typing,
    /// and Check then a touch for a check; Done in the app stops.
    ///
    /// Example: slate record tests/sign-in.slate -- target/debug/my-app
    ///
    /// Example: slate record tests/sign-in.slate --to phone
    Record(record_test::RecordArgs),
    /// Named environments, [env.<name>] in slate.toml.
    Env {
        #[command(subcommand)]
        command: EnvCommand,
    },
    /// Check an app for what makes it hard to test.
    Doctor {
        #[command(subcommand)]
        command: DoctorCommand,
    },
    /// Install a build on a device, in any format: an .apk, .aab, .apks, .app, .ipa, .zip, .tar.gz or .dmg,
    /// a path or an https URL. It installs over the app, keeping its data; an iPhone build is converted for a
    /// simulator. With --mac, a Mac app is unpacked and its executable printed.
    Install(install::InstallArgs),
    /// Builds from a URL, kept in a cache slate checks.
    Build {
        #[command(subcommand)]
        command: BuildCommand,
    },
    /// Time how long things take on a device.
    Bench {
        #[command(subcommand)]
        command: BenchCommand,
    },
}

#[derive(Debug, Subcommand)]
enum BenchCommand {
    /// Time the OS's touches on an Android device or iOS simulator, from the Mac: connecting, the first tap,
    /// then taps, swipes, reading the screen, Back and Home, each --reps times, with p50 and p95. Back and
    /// Home come last, as they leave the app in front.
    ///
    /// Example: slate bench os-taps --device emulator-5554 --json android.json
    OsTaps(bench::OsTapsArgs),
}

#[derive(Debug, Subcommand)]
enum BuildCommand {
    /// Download a build into $SLATE_HOME/builds and print its path. It's
    /// checked against --sha256, else the MD5 the server gives, and kept: a
    /// pinned copy is used with no request, and another is downloaded again
    /// only when the server's ETag or size changes. When the server can't be
    /// reached, the cached copy is used with a warning. An env's build and
    /// [app] path take a URL too, and fetch it the same way.
    ///
    /// Example: slate build fetch https://example.com/app-release.apk --sha256 <hex>
    Fetch(builds::FetchArgs),
}

#[derive(Debug, Subcommand)]
enum EnvCommand {
    /// Set a connected device up as an environment says: read each
    /// permission the app has, take it to the state the environment wants
    /// (the OS's own tool, or the app's request with slate answering the
    /// prompt), read it again and write the record slate drive --env checks.
    /// Exits 4 naming each permission it can't reach, and why. slate drive
    /// --env does this itself before the first test.
    ///
    /// Example: slate env up --env first-launch --to phone
    Up(env::permissions::UpArgs),
    /// Check every environment in slate.toml, with slate.local.toml merged, without a device: keys, permission
    /// names and states, fresh-install rules, a build path that isn't there and a build URL that isn't https or
    /// doesn't answer. Exits 2 when one has a problem.
    ///
    /// Example: slate env check
    ///
    /// Example: slate env check slate.toml apps/shop/slate.toml
    Check(env::check::CheckArgs),
}

#[derive(Debug, Subcommand)]
enum DoctorCommand {
    /// Report accessibility ids that two nodes share and controls with no id,
    /// on the screen a connected app shows or on every screen some tests pass
    /// through. Exits 1 when it finds any.
    ///
    /// Example: slate doctor ids --to phone
    ///
    /// Example: slate doctor ids --steps tests/*.slate --skip ids.skip --json
    Ids(doctor::DoctorArgs),
    /// Report what a person using VoiceOver or a keyboard runs into: controls
    /// with no label, controls Tab can't reach, Tab going against the reading
    /// order, text too faint for WCAG AA and targets under 24x24 points. It
    /// presses Tab through the window. docs/accessibility-checks.md says what
    /// each check counts. Exits 1 when it finds any.
    ///
    /// Example: slate doctor accessibility --to app
    ///
    /// Example: slate doctor a11y --steps tests/*.slate --skip a11y.skip --json
    #[command(visible_alias = "a11y")]
    Accessibility(doctor::DoctorArgs),
}

#[derive(Debug, clap::Args)]
pub struct ShootArgs {
    /// Where to write the PNG (in points: a 1280x820 window gives a 1280x820 image).
    #[arg(long)]
    pub out: PathBuf,
    /// The window size in points, WIDTHxHEIGHT. The app's own size when left out.
    #[arg(long, value_parser = Size::parse)]
    pub size: Option<Size>,
    /// Milliseconds from opening the window to the shot, for the app to load.
    #[arg(long, default_value_t = 1000)]
    pub wait: u64,
    /// Give up when there's no shot this many milliseconds after the wait.
    #[arg(long, default_value_t = 30_000)]
    pub timeout: u64,
    #[command(flatten)]
    pub look: look::LookArgs,
    /// The app and its arguments, after `--`.
    #[arg(last = true, required = true, value_name = "APP")]
    pub app: Vec<String>,
}

#[derive(Debug, clap::Args)]
#[command(group(clap::ArgGroup::new("kind").required(true).args(["android", "simulator", "ios", "mac"])))]
pub struct ConnectArgs {
    /// The name to save the connection as, for --to.
    #[arg(long = "as", value_name = "NAME", default_value = connect::DEFAULT_NAME)]
    pub name: String,
    /// An Android app, by its package: launched with `adb shell am start`, reached through `adb forward`.
    #[arg(long, value_name = "PACKAGE")]
    pub android: Option<String>,
    /// The Android device's serial, when adb sees more than one.
    #[arg(long, requires = "android")]
    pub serial: Option<String>,
    /// An app in the iOS simulator, by its bundle id: launched with `xcrun simctl launch`.
    #[arg(long, value_name = "BUNDLE")]
    pub simulator: Option<String>,
    /// The simulator, by its udid or name. The booted one when left out.
    #[arg(long, requires = "simulator", value_name = "DEVICE")]
    pub device: Option<String>,
    /// An app on an iPhone over USB, by its bundle id: launched with `xcrun devicectl`, reached through `iproxy`.
    #[arg(long, value_name = "BUNDLE", requires = "udid")]
    pub ios: Option<String>,
    /// The iPhone's udid.
    #[arg(long, requires = "ios")]
    pub udid: Option<String>,
    /// A Mac app: the app and its arguments after `--` to launch it, or none to attach to one on --port.
    #[arg(long)]
    pub mac: bool,
    /// The server's port: on the Mac for a Mac app or simulator, on the phone for --ios (7528 when left out).
    /// Picked free when slate launches a Mac app or simulator app; found among 7528-7537 by the token when
    /// attaching to a simulator app.
    #[arg(long)]
    pub port: Option<u16>,
    /// The token to use: the one a debug build printed in its "slate: serving on" line when attaching.
    /// Made fresh for each launch when left out.
    #[arg(long)]
    pub token: Option<String>,
    /// Don't launch the app: reach one that's serving already.
    #[arg(long)]
    pub attach: bool,
    /// A Mac app's window size in points, WIDTHxHEIGHT.
    #[arg(long, value_parser = Size::parse, requires = "mac")]
    pub size: Option<Size>,
    /// Show a Mac app's window rather than run it hidden under SLATE=1.
    #[arg(long, requires = "mac")]
    pub shown: bool,
    /// Milliseconds to wait for the app's server to answer.
    #[arg(long, default_value_t = 30_000)]
    pub timeout: u64,
    #[command(flatten)]
    pub look: look::LookArgs,
    /// The slate.toml whose [app] gives the time and look, instead of the nearest one.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// The Mac app and its arguments, after `--`.
    #[arg(last = true, value_name = "APP", conflicts_with_all = ["android", "simulator", "ios"])]
    pub app: Vec<String>,
}

#[derive(Debug, clap::Args)]
pub struct DisconnectArgs {
    /// The connection.
    #[arg(long = "as", value_name = "NAME", default_value = connect::DEFAULT_NAME)]
    pub name: String,
    /// Leave the app running.
    #[arg(long)]
    pub keep_app: bool,
}

#[derive(Debug, clap::Args)]
pub struct TreeArgs {
    /// The connection, from slate connect --as.
    #[arg(long, value_name = "NAME", default_value = connect::DEFAULT_NAME)]
    pub to: String,
    /// Print only the nodes this selector picks, one a line with its ref.
    #[arg(long)]
    pub select: Option<String>,
    /// Write the tree to this file instead of printing it.
    #[arg(long)]
    pub out: Option<PathBuf>,
}

#[derive(Debug, clap::Args)]
pub struct ActArgs {
    /// The connection, from slate connect --as.
    #[arg(long, value_name = "NAME", default_value = connect::DEFAULT_NAME)]
    pub to: String,
    /// The act as JSON, such as {"press": "send"}.
    pub body: String,
}

#[derive(Debug, clap::Args)]
pub struct ShotArgs {
    /// The connection, from slate connect --as.
    #[arg(long, value_name = "NAME", default_value = connect::DEFAULT_NAME)]
    pub to: String,
    /// Where to write the PNG, in points.
    #[arg(long)]
    pub out: PathBuf,
}

/// A tag for `--tags`, with or without its `@`.
fn tag(text: &str) -> Result<String, String> {
    let tag = text.strip_prefix('@').unwrap_or(text);
    if tag.is_empty() || !tag.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("{text:?} isn't a tag: letters, digits, - and _, like smoke"));
    }
    Ok(tag.to_owned())
}

#[derive(Debug, clap::Args)]
pub struct CheckArgs {
    /// Steps files and .slate test files, and folders to check every .json and .slate in.
    #[arg(required = true, value_name = "FILE")]
    pub files: Vec<PathBuf>,
    /// Print what each file holds, or why it doesn't read, as one JSON object.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, clap::Args)]
pub struct DriveArgs {
    /// The tests: steps files, each a test, a JSON list such as [{"click": {"x": 40, "y": 60}}, {"type": "hi"},
    /// {"key": "cmd-k"}, {"shot": "palette"}]; and .slate test files, each test block a test. See the README
    /// for every step. A file that doesn't read stops the run (exit 2).
    #[arg(long, required = true, num_args = 1.., value_name = "FILE")]
    pub steps: Vec<PathBuf>,
    /// The run folder, made if missing: what the steps save (in a folder a test when there's more than one),
    /// captures/ and the reports.
    #[arg(long)]
    pub out: PathBuf,
    #[command(flatten)]
    pub project: launch::ProjectArgs,
    /// The window size in points, WIDTHxHEIGHT. slate.toml's, else the app's own size, when left out.
    #[arg(long, value_parser = Size::parse, conflicts_with = "to")]
    pub size: Option<Size>,
    /// Milliseconds from opening the window to the first step, for the app to load [default: 1000].
    #[arg(long)]
    pub wait: Option<u64>,
    /// Give up when the steps of an app launched for a test haven't finished this many milliseconds after the
    /// wait and their own waits [default: 30000].
    #[arg(long)]
    pub timeout: Option<u64>,
    /// Milliseconds slate.toml's app gets to answer once launched [default: 30000].
    #[arg(long, conflicts_with = "to")]
    pub launch_timeout: Option<u64>,
    /// Play the tests across this many hidden instances of the app (at most 10), from one queue, as one run
    /// [default: 1].
    #[arg(long, value_name = "N", conflicts_with = "to",
          value_parser = clap::value_parser!(u16).range(1..=config::MAX_PARALLEL as i64))]
    pub parallel: Option<u16>,
    /// Launch slate.toml's app afresh even when an instance left running still answers.
    #[arg(long, conflicts_with = "to")]
    pub fresh: bool,
    /// Play the steps through this connection's server (from slate connect --as) instead of launching an app.
    #[arg(long, value_name = "NAME")]
    pub to: Option<String>,
    /// How to tell the run on stdout.
    #[arg(long, value_enum, default_value_t)]
    pub format: Format,
    /// When to shoot the app by itself, into <out>/captures/ (with an app's server) [default: failure].
    #[arg(long, value_enum)]
    pub shots: Option<Shots>,
    /// Record each test, into <out>/captures/<test>.mp4 or .gif (with an app's server).
    #[arg(long)]
    pub record: bool,
    /// How to save recordings: MP4 needs ffmpeg on the PATH [default: auto].
    #[arg(long, value_enum)]
    pub video: Option<Video>,
    /// Save the pictures compare steps find new or different as their baselines (with an app's server).
    #[arg(long)]
    pub update_baselines: bool,
    /// Start random picks (random in a .slate file) from this seed, to play a run's picks again. Every run
    /// says its seed.
    #[arg(long, value_name = "N")]
    pub seed: Option<u64>,
    /// Pause before the steps on this line, FILE:LINE, and wait on stdin for resume, step or stop, one a
    /// line; give it again for more. Stdout is --format ndjson with a "paused" event at each stop. Needs an
    /// app's server.
    #[arg(long, value_name = "FILE:LINE", value_parser = debug::Breakpoint::parse)]
    pub break_at: Vec<debug::Breakpoint>,
    /// Run again each time a test file, a file it imports or slate.toml is saved, until stopped. slate.toml's
    /// app stays up between runs (--fresh launches it for each).
    #[arg(long, conflicts_with = "break_at")]
    pub watch: bool,
    /// Play only the tests <out>/report.json says failed in the last run there, each row by its name. With
    /// --watch, everything runs again once none fail.
    #[arg(long)]
    pub failed: bool,
    /// Play only the tests with any of these tags (@smoke in a .slate file): --tags smoke,inbox, or give it
    /// again.
    #[arg(long = "tags", visible_alias = "tag", value_name = "TAG", value_parser = tag, value_delimiter = ',')]
    pub tag: Vec<String>,
    /// Leave out the tests with any of these tags, even ones --tags picks: --exclude-tags slow,flaky, or give
    /// it again.
    #[arg(long = "exclude-tags", visible_alias = "skip-tag", value_name = "TAG", value_parser = tag,
          value_delimiter = ',')]
    pub skip_tag: Vec<String>,
    /// Set the device up as this [env.<name>] of slate.toml says before the first test, and stop when it
    /// isn't; tests that need what it doesn't provide (needs in a .slate file) are skipped.
    #[arg(long, value_name = "NAME")]
    pub env: Option<String>,
    #[command(flatten)]
    pub look: look::LookArgs,
    /// Play only the tests whose name has this in it, any case; give it again for any of several.
    #[arg(short = 't', long = "test", value_name = "NAME")]
    pub test: Vec<String>,
    /// The app and its arguments, after `--`: launched for each test, playing the steps itself. Without it,
    /// slate.toml's app runs as instances slate drives through their server.
    #[arg(last = true, conflicts_with = "to", value_name = "APP")]
    pub app: Vec<String>,
}

impl DriveArgs {
    /// The flags that win over slate.toml.
    pub fn flags(&self) -> config::Flags {
        let name = |value: Option<clap::builder::PossibleValue>| value.map(|value| value.get_name().to_owned());
        config::Flags {
            app: self.app.clone(),
            size: self.size,
            reuse: self.fresh.then_some(false),
            launch: self.launch_timeout,
            wait: self.wait,
            test: self.timeout,
            shots: self.shots.and_then(|shots| name(shots.to_possible_value())),
            record: self.record.then_some(true),
            video: self.video.and_then(|video| name(video.to_possible_value())),
            parallel: self.parallel.map(usize::from),
            env: self.env.clone(),
            look: self.look.look(),
            ..self.project.flags()
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // Stops what a slate that's gone left running, and, when this one
    // ends, what it started. steps and help only print.
    let quiet = matches!(
        cli.command,
        Command::WatchInstance(_)
            | Command::Steps(_)
            | Command::Help(_)
            | Command::Explain(_)
            | Command::Skill(_)
            | Command::Capabilities(_)
            | Command::InitAgents(_)
    );
    let _procs = (!quiet).then(procs::Session::begin);
    // Launching and reaching an app are what shoot, connect and disconnect do.
    let done = |result: Result<(), String>| result.map(|()| Code::Pass).map_err(Exit::connect);
    let result = match cli.command {
        Command::Shoot(args) => done(shoot::run(&args)),
        Command::Drive(args) if args.watch => rerun::watch(&args),
        Command::Drive(args) => run::drive(&args),
        Command::Check(args) => run::check(&args.files, args.json),
        Command::Steps(args) => help::steps(&args),
        Command::Help(args) => help::help(Cli::command(), &args),
        Command::Explain(args) => explain::explain(&args),
        Command::Skill(args) => skill::skill(&args),
        Command::Capabilities(args) => skill::capabilities(&Cli::command(), &args),
        Command::InitAgents(args) => skill::init_agents(&args),
        Command::Connect(args) => done(connect::run(&args)),
        Command::Disconnect(args) => done(connect::disconnect(&args.name, args.keep_app)),
        Command::Config(args) => launch::config_command(&args).map(|()| Code::Pass).map_err(Exit::config),
        Command::Up(args) => done(launch::up_command(&args)),
        Command::Health(args) => done(launch::health_command(&args)),
        Command::Cleanup(args) => done(launch::cleanup_command(&args)),
        Command::WatchInstance(args) => done(launch::watch(&args.id, args.owner)),
        Command::Procs(args) => procs::command(&args).map(|()| Code::Pass).map_err(Exit::connect),
        Command::Tree(args) => remote::tree_command(&args).map(|()| Code::Pass),
        Command::Act(args) => remote::act_command(&args).map(|()| Code::Pass),
        Command::Shot(args) => remote::shot_command(&args).map(|()| Code::Pass),
        Command::Pick(args) => done(pick::run(&args)),
        Command::Record(args) => done(record_test::run(&args)),
        Command::Env { command: EnvCommand::Up(args) } => env::permissions::up_command(&args).map(|()| Code::Pass),
        Command::Env { command: EnvCommand::Check(args) } => env::check::run(&args),
        Command::Doctor { command: DoctorCommand::Ids(args) } => doctor::ids(&args),
        Command::Doctor { command: DoctorCommand::Accessibility(args) } => doctor::accessibility(&args),
        Command::Install(args) => install::command(&args).map(|()| Code::Pass).map_err(Exit::from),
        Command::Build { command: BuildCommand::Fetch(args) } => {
            builds::fetch_command(&args).map(|()| Code::Pass).map_err(Exit::from)
        }
        Command::Bench { command: BenchCommand::OsTaps(args) } => bench::os_taps(&args).map(|()| Code::Pass),
    };
    let code = match result {
        Ok(code) => code,
        Err(exit) => {
            eprintln!("slate: {exit}");
            exit.code
        }
    };
    ExitCode::from(code as u8)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn command(args: &[&str]) -> Result<Command, clap::Error> {
        Ok(Cli::try_parse_from(std::iter::once("slate").chain(args.iter().copied()))?.command)
    }

    fn parse(args: &[&str]) -> Result<ShootArgs, clap::Error> {
        match command(args)? {
            Command::Shoot(args) => Ok(args),
            other => panic!("not a shoot: {other:?}"),
        }
    }

    fn parse_drive(args: &[&str]) -> Result<DriveArgs, clap::Error> {
        match command(args)? {
            Command::Drive(args) => Ok(args),
            other => panic!("not a drive: {other:?}"),
        }
    }

    #[test]
    fn drive_takes_tags_with_or_without_their_at() {
        let args = parse_drive(&[
            "drive",
            "--steps",
            "a.slate",
            "--out",
            "o",
            "--tags",
            "@smoke,inbox",
            "--tag",
            "nightly",
            "--exclude-tags",
            "slow",
            "--skip-tag",
            "@flaky",
            "-t",
            "sends mail",
            "--test",
            "Login",
        ])
        .unwrap();
        let owned = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect::<Vec<_>>();
        assert_eq!(args.tag, owned(&["smoke", "inbox", "nightly"]));
        assert_eq!(args.skip_tag, owned(&["slow", "flaky"]));
        assert_eq!(args.test, owned(&["sends mail", "Login"]));
        assert!(parse_drive(&["drive", "--steps", "a.slate", "--out", "o", "--tag", "a b"]).is_err());
    }

    #[test]
    fn drive_reads_its_steps_out_folder_and_app() {
        let args =
            parse_drive(&["drive", "--steps", "s.json", "--out", "shots", "--size", "800x500", "--", "app", "-v"])
                .unwrap();
        assert_eq!(args.steps, [PathBuf::from("s.json")]);
        assert!(args.tag.is_empty() && args.skip_tag.is_empty() && args.test.is_empty());
        assert_eq!((args.format, args.shots, args.record, args.video), (Format::Text, None, false, None));
        assert_eq!(args.out, PathBuf::from("shots"));
        assert_eq!(args.size, Some(Size { width: 800., height: 500. }));
        assert_eq!((args.wait, args.timeout), (None, None));
        assert_eq!(args.app, ["app", "-v"]);
    }

    #[test]
    fn drive_takes_an_environment() {
        let args = parse_drive(&["drive", "--steps", "s.slate", "--out", "o", "--env", "first-launch", "--to", "sim"])
            .unwrap();
        assert_eq!(args.flags().env.as_deref(), Some("first-launch"));
        assert_eq!(parse_drive(&["drive", "--steps", "s.slate", "--out", "o"]).unwrap().flags().env, None);
        match command(&["config", "--env", "first-launch"]).unwrap() {
            Command::Config(args) => assert_eq!(args.env.as_deref(), Some("first-launch")),
            other => panic!("not a config: {other:?}"),
        }
    }

    #[test]
    fn drive_needs_steps_and_an_out_folder() {
        assert!(parse_drive(&["drive", "--out", "o", "--", "app"]).is_err());
        assert!(parse_drive(&["drive", "--steps", "s.json", "--", "app"]).is_err());
        // slate.toml can name the app.
        assert!(parse_drive(&["drive", "--steps", "s.json", "--out", "o"]).is_ok());
    }

    #[test]
    fn drive_flags_win_over_slate_toml() {
        let args = parse_drive(&[
            "drive",
            "--steps",
            "s.json",
            "--out",
            "o",
            "--parallel",
            "4",
            "--fresh",
            "--wait",
            "5",
            "--timeout",
            "6",
            "--launch-timeout",
            "7",
            "--shots",
            "never",
            "--video",
            "mp4",
            "--var",
            "user=ann",
            "--config",
            "x/slate.toml",
        ])
        .unwrap();
        let flags = args.flags();
        assert_eq!((flags.parallel, flags.reuse, flags.record), (Some(4), Some(false), None));
        assert_eq!((flags.wait, flags.test, flags.launch), (Some(5), Some(6), Some(7)));
        assert_eq!((flags.shots.as_deref(), flags.video.as_deref()), (Some("never"), Some("mp4")));
        assert_eq!(flags.vars, [("user".to_owned(), "ann".to_owned())]);
        assert_eq!(args.project.config, Some(PathBuf::from("x/slate.toml")));
        let none = parse_drive(&["drive", "--steps", "s.json", "--out", "o"]).unwrap().flags();
        assert_eq!((none.parallel, none.reuse, none.shots, none.wait), (None, None, None, None));
        assert!(parse_drive(&["drive", "--steps", "s.json", "--out", "o", "--parallel", "11"]).is_err());
        assert!(parse_drive(&["drive", "--steps", "s.json", "--out", "o", "--parallel", "0"]).is_err());
        assert!(parse_drive(&["drive", "--steps", "s.json", "--out", "o", "--to", "p", "--parallel", "2"]).is_err());
    }

    #[test]
    fn drive_takes_several_steps_files_and_how_to_report() {
        let args = parse_drive(&[
            "drive", "--steps", "a.json", "b.json", "--steps", "c.json", "--out", "run", "--format", "junit",
            "--shots", "every", "--record", "--video", "gif", "--to", "phone",
        ])
        .unwrap();
        assert_eq!(args.steps, [PathBuf::from("a.json"), "b.json".into(), "c.json".into()]);
        assert_eq!(
            (args.format, args.shots, args.record, args.video),
            (Format::Junit, Some(Shots::Every), true, Some(Video::Gif))
        );
        assert!(parse_drive(&["drive", "--steps", "a.json", "--out", "o", "--format", "xml", "--", "app"]).is_err());
    }

    #[test]
    fn build_fetch_takes_a_url_and_a_pin() {
        let Command::Build { command: BuildCommand::Fetch(fetch) } =
            command(&["build", "fetch", "https://x.com/a.apk", "--sha256", "ab"]).unwrap()
        else {
            panic!()
        };
        assert_eq!((fetch.url.as_str(), fetch.sha256.as_deref()), ("https://x.com/a.apk", Some("ab")));
        assert!(command(&["build", "fetch"]).is_err(), "a URL is required");
    }

    #[test]
    fn install_takes_a_build_and_one_device() {
        let Command::Install(install) = command(&["install", "app.aab", "--device", "emulator-5554"]).unwrap() else {
            panic!()
        };
        assert_eq!((install.build.as_str(), install.device.as_deref()), ("app.aab", Some("emulator-5554")));
        assert!(matches!(command(&["install", "Demo.dmg", "--mac"]).unwrap(), Command::Install(args) if args.mac));
        assert!(command(&["install", "app.apk"]).is_err(), "a device is required");
        assert!(command(&["install", "app.apk", "--to", "a", "--mac"]).is_err(), "only one");
    }

    #[test]
    fn check_takes_files() {
        let Command::Check(check) = command(&["check", "a.json", "tests"]).unwrap() else { panic!() };
        assert_eq!(check.files, [PathBuf::from("a.json"), "tests".into()]);
        assert!(!check.json);
        let Command::Check(check) = command(&["check", "tests", "--json"]).unwrap() else { panic!() };
        assert!(check.json);
        assert!(command(&["check"]).is_err());
    }

    #[test]
    fn steps_takes_words_and_json() {
        let Command::Steps(steps) = command(&["steps", "long", "press", "--json"]).unwrap() else { panic!() };
        assert_eq!((steps.words.as_slice(), steps.json), (["long".to_owned(), "press".into()].as_slice(), true));
        let Command::Steps(all) = command(&["steps"]).unwrap() else { panic!() };
        assert!(all.words.is_empty() && !all.json);
        assert_eq!(help::steps(&all).unwrap(), Code::Pass);
        let none = help::StepsArgs { words: vec!["no-such-word".into()], json: true };
        assert_eq!(help::steps(&none).unwrap_err().code, Code::Parse);
    }

    #[test]
    fn help_is_slates_own_command() {
        let Command::Help(help) = command(&["help", "doctor", "ids", "--json"]).unwrap() else { panic!() };
        assert_eq!((help.command.as_slice(), help.json), (["doctor".to_owned(), "ids".into()].as_slice(), true));
        let unknown = help::HelpArgs { command: vec!["wiggle".into()], json: true };
        assert_eq!(help::help(Cli::command(), &unknown).unwrap_err().code, Code::Parse);
        let hidden = help::HelpArgs { command: vec!["watch-instance".into()], json: true };
        assert!(help::help(Cli::command(), &hidden).is_err());
        let found = help::HelpArgs { command: vec!["a11y".into()], json: false };
        assert!(help::help(Cli::command(), &found).is_err(), "a11y is doctor's, not slate's");
    }

    #[test]
    fn explain_skill_capabilities_and_init_agents_parse() {
        let Command::Explain(explain) = command(&["explain", "exit", "3", "--json"]).unwrap() else { panic!() };
        assert_eq!((explain.words, explain.json), (vec!["exit".to_string(), "3".to_string()], true));
        let Command::Skill(skill) = command(&["skill", "tests", "--path"]).unwrap() else { panic!() };
        assert_eq!((skill.topic.as_deref(), skill.path, skill.json), (Some("tests"), true, false));
        let Command::Capabilities(capabilities) = command(&["capabilities", "--json"]).unwrap() else { panic!() };
        assert!(capabilities.json);
        let Command::InitAgents(init) = command(&["init-agents", "app", "--force"]).unwrap() else { panic!() };
        assert_eq!((init.folder, init.force, init.print), (std::path::PathBuf::from("app"), true, false));
        let Command::InitAgents(here) = command(&["init-agents"]).unwrap() else { panic!() };
        assert_eq!(here.folder, std::path::PathBuf::from("."));
        assert!(command(&["init-agents", "--force", "--print"]).is_err());
    }

    #[test]
    fn help_json_has_every_command_and_its_args() {
        let json = help::command_json(&Cli::command(), "slate");
        assert_eq!(json["path"], "slate");
        let commands = json["commands"].as_array().unwrap();
        let names: Vec<&str> = commands.iter().map(|command| command["name"].as_str().unwrap()).collect();
        for name in ["shoot", "drive", "check", "steps", "help", "doctor", "env"] {
            assert!(names.contains(&name), "{name} isn't in {names:?}");
        }
        assert!(!names.contains(&"watch-instance"), "hidden commands are left out");
        let check = commands.iter().find(|command| command["name"] == "check").unwrap();
        assert_eq!(check["path"], "slate check");
        let args = check["args"].as_array().unwrap();
        let files = args.iter().find(|arg| arg["name"] == "files").unwrap();
        assert_eq!(
            (&files["positional"], &files["required"], &files["multiple"]),
            (&json!(true), &json!(true), &json!(true))
        );
        assert_eq!(files["value_names"], json!(["FILE"]));
        let flag = args.iter().find(|arg| arg["name"] == "json").unwrap();
        assert_eq!((&flag["long"], &flag["takes_value"]), (&json!("--json"), &json!(false)));
        let doctor = commands.iter().find(|command| command["name"] == "doctor").unwrap();
        let a11y = doctor["commands"].as_array().unwrap().iter().find(|c| c["name"] == "accessibility").unwrap();
        assert_eq!((&a11y["path"], &a11y["aliases"]), (&json!("slate doctor accessibility"), &json!(["a11y"])));
        let drive = commands.iter().find(|command| command["name"] == "drive").unwrap();
        let format = drive["args"].as_array().unwrap().iter().find(|arg| arg["name"] == "format").unwrap();
        assert!(format["possible_values"].as_array().unwrap().contains(&json!("junit")), "{format}");
    }

    #[test]
    fn drive_to_a_connection_takes_no_app() {
        let args = parse_drive(&["drive", "--steps", "s.json", "--out", "o", "--to", "phone"]).unwrap();
        assert_eq!((args.to.as_deref(), args.app.len()), (Some("phone"), 0));
        assert!(parse_drive(&["drive", "--steps", "s.json", "--out", "o", "--to", "phone", "--", "app"]).is_err());
        assert!(parse_drive(&["drive", "--steps", "s.json", "--out", "o", "--to", "p", "--size", "8x8"]).is_err());
    }

    #[test]
    fn tree_act_and_shot_use_the_default_connection() {
        let Command::Act(act) = command(&["act", r#"{"press": "send"}"#]).unwrap() else { panic!() };
        assert_eq!((act.to.as_str(), act.body.as_str()), ("app", r#"{"press": "send"}"#));
        let Command::Tree(tree) = command(&["tree", "--to", "phone", "--select", "button"]).unwrap() else { panic!() };
        assert_eq!((tree.to.as_str(), tree.select.as_deref()), ("phone", Some("button")));
        assert!(command(&["shot"]).is_err(), "--out is required");
    }

    #[test]
    fn shoot_reads_its_options_and_the_app_after_the_dashes() {
        let args = parse(&[
            "shoot",
            "--out",
            "a.png",
            "--size",
            "1440x900",
            "--wait",
            "2500",
            "--",
            "kaepora-mac",
            "--sample",
            "/tmp/s",
        ])
        .unwrap();
        assert_eq!(args.out, PathBuf::from("a.png"));
        assert_eq!(args.size, Some(Size { width: 1440., height: 900. }));
        assert_eq!(args.wait, 2500);
        assert_eq!(args.app, ["kaepora-mac", "--sample", "/tmp/s"]);
    }

    #[test]
    fn shoot_defaults() {
        let args = parse(&["shoot", "--out", "a.png", "--", "app"]).unwrap();
        assert_eq!(args.size, None);
        assert_eq!(args.wait, 1000);
        assert_eq!(args.timeout, 30_000);
    }

    #[test]
    fn shoot_needs_an_app_and_a_good_size() {
        assert!(parse(&["shoot", "--out", "a.png"]).is_err());
        assert!(parse(&["shoot", "--out", "a.png", "--size", "big", "--", "app"]).is_err());
        assert!(parse(&["shoot", "--", "app"]).is_err(), "--out is required");
    }
}
