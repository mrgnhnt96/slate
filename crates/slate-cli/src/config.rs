//! `slate.toml`: a project's app, timeouts, seed data, run options and
//! variables, so a run needs no long command line.
//!
//! A setting comes from the first of: the command's flag, a `.slate` test
//! file's `app` block (`lang.rs`), the project file (the nearest
//! `slate.toml` above the current folder, or `--config`), the per-folder
//! file (a `slate.toml` in a test file's own folder). A path in a file is
//! read from that file's folder.
//!
//! A variable's value is one person's: it comes from the first of `--var`,
//! the git-ignored `slate.local.toml` beside the project file (or in the
//! current folder), its environment variable (`SLATE_VAR_<NAME>`, or the one
//! it names), then the default a file gives. A secret's value shows as `***`
//! wherever slate prints it.
//!
//! ```toml
//! [app]
//! path = "target/debug/hello"
//! args = ["--data", "${data}"]
//! size = "1280x820"
//! port = 7600          # the first port to try; a free one when it's taken
//! reuse = true         # keep the app between runs, and reuse it while it answers
//! time = 2026-03-14T09:26  # the time the app shows, and the look it gets
//! zone = "Europe/Berlin"   # (docs/time-and-look.md); each left as the
//! appearance = "dark"      # device has it when left out
//! accent = "#1e88e5"
//! text_size = 1.5
//! locale = "de-DE"
//!
//! [timeouts]           # milliseconds
//! launch = 30000       # for the app's server to answer
//! wait = 1000          # from the app answering to the first step
//! test = 30000
//! settle = 2000        # for the app to be idle after a step that acts
//!
//! [seed]
//! dir = "fixtures/data"
//! copy = "each"        # before each launch, or "once": the first time only
//! # instance = "<id>"  # instead of dir: a golden instance's data folder
//!
//! [run]
//! shots = "failure"    # failure, every or never
//! record = false
//! video = "auto"       # auto, gif or mp4
//! parallel = 2
//! settle = true        # wait for the app to be idle after each step that acts
//!
//! [vars.password]
//! description = "The test account's password"
//! secret = true        # never printed
//! env = "TEST_PASSWORD" # the environment variable that fills it (SLATE_VAR_PASSWORD when left out)
//!
//! [env.android-denied] # a named test environment, for --env (env.rs)
//! device = { android = "emulator-5554" }
//! app = "com.example.app"
//! permissions = { camera = "denied" }
//! ```
//!
//! ```toml
//! # slate.local.toml, kept out of git
//! [vars]
//! password = "hunter2"
//!
//! [env.android-denied] # its keys win over slate.toml's for that environment
//! device = { android = "R58M123" }
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use slate::Size;
use slate::look::{Key, Look};

use crate::env::{EnvFile, Environment, Table};

/// The file's name.
pub const FILE_NAME: &str = "slate.toml";

/// The name of one person's file of variable values, beside the project
/// file and kept out of git.
pub const LOCAL_NAME: &str = "slate.local.toml";

/// How a secret's value shows.
pub const HIDDEN: &str = "***";

/// The most app instances `--parallel` runs.
pub const MAX_PARALLEL: usize = 10;

/// Names `${…}` gives that aren't variables: filled in for each instance.
pub const BUILT_INS: [&str; 3] = ["data", "port", "slot"];

const SHOTS: [&str; 3] = ["failure", "every", "never"];
const VIDEOS: [&str; 3] = ["auto", "gif", "mp4"];

/// One `slate.toml`, as written.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct File {
    #[serde(default)]
    pub app: AppFile,
    #[serde(default)]
    pub timeouts: Timeouts,
    #[serde(default)]
    pub seed: SeedFile,
    #[serde(default)]
    pub run: RunFile,
    #[serde(default)]
    pub vars: BTreeMap<String, VarFile>,
    /// Named test environments, `[env.<name>]`.
    #[serde(default)]
    pub env: BTreeMap<String, EnvFile>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AppFile {
    pub path: Option<String>,
    pub args: Option<Vec<String>>,
    pub size: Option<String>,
    pub port: Option<u16>,
    pub shown: Option<bool>,
    pub reuse: Option<bool>,
    pub env: Option<BTreeMap<String, String>>,
    /// The time and look (`look.rs`): a string, or TOML's own date and time.
    pub time: Option<toml::Value>,
    pub zone: Option<String>,
    pub appearance: Option<String>,
    pub accent: Option<String>,
    pub text_size: Option<toml::Value>,
    pub locale: Option<String>,
}

impl AppFile {
    /// The time and look it sets, each checked.
    pub fn look(&self) -> Result<Look, String> {
        let time = match &self.time {
            None => None,
            Some(toml::Value::String(text)) => Some(text.clone()),
            Some(toml::Value::Datetime(at)) => Some(at.to_string()),
            Some(other) => return Err(format!("app.time: a date and time like 2026-03-14T09:26, not {other}")),
        };
        let text_size = match &self.text_size {
            None => None,
            Some(toml::Value::Integer(scale)) => Some(scale.to_string()),
            Some(toml::Value::Float(scale)) => Some(scale.to_string()),
            Some(other) => return Err(format!("app.text_size: a scale like 1.5, not {other}")),
        };
        let mut look = Look::default();
        let set = [
            (Key::Time, time),
            (Key::Zone, self.zone.clone()),
            (Key::Appearance, self.appearance.clone()),
            (Key::Accent, self.accent.clone()),
            (Key::TextSize, text_size),
            (Key::Locale, self.locale.clone()),
        ];
        for (key, value) in set {
            if let Some(value) = value {
                look.set(key, &value).map_err(|problem| format!("app.{}: {problem}", key.name()))?;
            }
        }
        Ok(look)
    }

    /// Sets `key` from a value `look.rs` has checked.
    pub fn set_look(&mut self, look: &Look) {
        let get = |key| look.get(key).map(str::to_owned);
        self.time = get(Key::Time).map(toml::Value::String);
        self.zone = get(Key::Zone);
        self.appearance = get(Key::Appearance);
        self.accent = get(Key::Accent);
        self.text_size = look.get(Key::TextSize).and_then(|scale| scale.parse().ok()).map(toml::Value::Float);
        self.locale = get(Key::Locale);
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Timeouts {
    pub launch: Option<u64>,
    pub wait: Option<u64>,
    pub test: Option<u64>,
    /// The most a step that acts waits for the app to be idle after it.
    pub settle: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SeedFile {
    pub dir: Option<String>,
    /// A golden instance's id: its data folder is the seed, in place of `dir`.
    pub instance: Option<String>,
    pub copy: Option<SeedCopy>,
}

/// When the seed folder is copied into an instance's data folder.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SeedCopy {
    /// Fresh before every launch.
    #[default]
    Each,
    /// The first time only; later launches keep what the app left.
    Once,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RunFile {
    pub shots: Option<String>,
    pub record: Option<bool>,
    pub video: Option<String>,
    pub parallel: Option<usize>,
    /// Whether a step that acts waits for the app to be idle after it.
    pub settle: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VarFile {
    pub description: Option<String>,
    pub default: Option<String>,
    #[serde(default)]
    pub secret: bool,
    /// The environment variable that fills it.
    pub env: Option<String>,
}

impl File {
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: Self = toml::from_str(text).map_err(|error| error.to_string().trim_end().to_owned())?;
        file.check()?;
        Ok(file)
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|error| format!("reading {}: {error}", path.display()))?;
        Self::parse(&text).map_err(|problem| format!("{}: {problem}", path.display()))
    }

    /// What the types alone don't catch.
    fn check(&self) -> Result<(), String> {
        if let Some(size) = &self.app.size {
            Size::parse(size).map_err(|problem| format!("app.size: {problem}"))?;
        }
        self.app.look()?.check().map_err(|problem| format!("app.time: {problem}"))?;
        if let Some(id) = &self.seed.instance {
            if self.seed.dir.is_some() {
                return Err("seed: give dir or instance, not both".into());
            }
            // It names files in the instances folder.
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                return Err(format!("seed.instance: {id:?} isn't an instance's id, as slate up prints it"));
            }
        }
        if let Some(shots) = &self.run.shots
            && !SHOTS.contains(&shots.as_str())
        {
            return Err(format!("run.shots is {shots:?}; it's one of {}", SHOTS.join(", ")));
        }
        if let Some(video) = &self.run.video
            && !VIDEOS.contains(&video.as_str())
        {
            return Err(format!("run.video is {video:?}; it's one of {}", VIDEOS.join(", ")));
        }
        if let Some(parallel) = self.run.parallel {
            check_parallel(parallel).map_err(|problem| format!("run.parallel: {problem}"))?;
        }
        for name in self.vars.keys() {
            check_var_name(name)?;
        }
        for (name, env) in &self.env {
            env.check(name)?;
        }
        Ok(())
    }
}

pub fn check_parallel(parallel: usize) -> Result<(), String> {
    if (1..=MAX_PARALLEL).contains(&parallel) {
        Ok(())
    } else {
        Err(format!("{parallel} instances; it's 1 to {MAX_PARALLEL}"))
    }
}

fn check_var_name(name: &str) -> Result<(), String> {
    let fine = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if name.is_empty() || !name.chars().all(fine) || name.starts_with(|c: char| c.is_ascii_digit()) {
        return Err(format!("variable {name:?} should be letters, digits and '_', not starting with a digit"));
    }
    if BUILT_INS.contains(&name) {
        return Err(format!("variable {name:?} is slate's own: ${{{name}}} is filled in for each instance"));
    }
    Ok(())
}

/// A file and the folder its paths are read from.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub path: PathBuf,
    pub file: File,
}

impl Layer {
    pub fn read(path: &Path) -> Result<Self, String> {
        Ok(Self { path: path.to_owned(), file: File::read(path)? })
    }

    fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }
}

/// `slate.local.toml`: one person's values for the project's variables,
/// and keys of its environments (their devices and builds).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Local {
    pub path: PathBuf,
    pub vars: BTreeMap<String, String>,
    pub env: BTreeMap<String, EnvFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalFile {
    #[serde(default)]
    vars: BTreeMap<String, String>,
    #[serde(default)]
    env: BTreeMap<String, EnvFile>,
}

impl Local {
    pub fn parse(path: &Path, text: &str) -> Result<Self, String> {
        let at = |problem: &str| format!("{}: {}", path.display(), problem.trim_end());
        let file: LocalFile = toml::from_str(text).map_err(|error| at(&error.to_string()))?;
        for (name, env) in &file.env {
            env.check(name).map_err(|problem| at(&problem))?;
        }
        Ok(Self { path: path.to_owned(), vars: file.vars, env: file.env })
    }

    /// The local file in `dir`, when there is one. One git doesn't ignore
    /// gets a warning, once a run: its values may be secrets.
    pub fn find(dir: &Path) -> Result<Option<Self>, String> {
        let path = dir.join(LOCAL_NAME);
        if !path.is_file() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&path).map_err(|error| format!("reading {}: {error}", path.display()))?;
        let local = Self::parse(&path, &text)?;
        static WARNED: std::sync::Once = std::sync::Once::new();
        if git_tracks(&path) {
            WARNED.call_once(|| {
                eprintln!(
                    "slate: warning: git doesn't ignore {}; add {LOCAL_NAME} to .gitignore, its values are yours alone",
                    path.display()
                );
            });
        }
        Ok(Some(local))
    }
}

/// Whether `path` is in a git repository that doesn't ignore it. Outside
/// one, or without git, it isn't.
fn git_tracks(path: &Path) -> bool {
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["check-ignore", "-q", "--"])
        .arg(path.file_name().unwrap_or_default())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.code() == Some(1))
}

/// The nearest `slate.toml` in `start` or a folder above it.
pub fn find_project(start: &Path) -> Option<PathBuf> {
    start.ancestors().map(|dir| dir.join(FILE_NAME)).find(|path| path.is_file())
}

/// The per-folder file for a test file: a `slate.toml` beside it that isn't
/// the project file.
pub fn folder_file(test: &Path, project: Option<&Path>) -> Option<PathBuf> {
    let dir = test.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let path = dir.join(FILE_NAME);
    if !path.is_file() {
        return None;
    }
    let same = |a: &Path, b: &Path| match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    (!project.is_some_and(|project| same(project, &path))).then_some(path)
}

/// What the command line says, each `None` leaving it to the files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Flags {
    /// The app and its arguments, after `--`.
    pub app: Vec<String>,
    pub size: Option<Size>,
    pub port: Option<u16>,
    pub shown: Option<bool>,
    pub reuse: Option<bool>,
    pub launch: Option<u64>,
    pub wait: Option<u64>,
    pub test: Option<u64>,
    pub shots: Option<String>,
    pub record: Option<bool>,
    pub video: Option<String>,
    pub parallel: Option<usize>,
    /// `--var name=value`.
    pub vars: Vec<(String, String)>,
    /// `--env name`: the test environment the run sets up.
    pub env: Option<String>,
    /// `--time`, `--zone` and the rest of the time and look.
    pub look: Look,
}

/// Each time and look setting a run sets, and where it came from.
pub type Told = Vec<(Key, Set<String>)>;

/// Where a setting came from, for `slate config`.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Flag,
    File(PathBuf),
    Env(String),
    Default,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Flag => write!(f, "command line"),
            Source::File(path) => write!(f, "{}", path.display()),
            Source::Env(name) => write!(f, "${name}"),
            Source::Default => write!(f, "default"),
        }
    }
}

/// A setting and where it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Set<T> {
    pub value: T,
    pub from: Source,
}

/// The app to launch.
#[derive(Clone, Debug, PartialEq)]
pub struct AppSettings {
    /// A path (read from the folder of the file that gave it), a name to
    /// find on the PATH, or an https URL to fetch the app from.
    pub program: String,
    pub args: Vec<String>,
    pub size: Option<Size>,
    pub port: Option<u16>,
    pub shown: bool,
    pub reuse: bool,
    pub env: BTreeMap<String, String>,
    /// The time and look it's launched with.
    pub look: Look,
    pub seed: Option<Seed>,
    /// The folder it runs in: the project file's, else the current one.
    pub cwd: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Seed {
    pub from: SeedFrom,
    pub copy: SeedCopy,
}

/// What an instance's data folder is seeded with.
#[derive(Clone, Debug, PartialEq)]
pub enum SeedFrom {
    Dir(PathBuf),
    /// The data folder of the instance with this id.
    Instance(String),
}

impl fmt::Display for SeedFrom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dir(dir) => dir.display().fmt(f),
            Self::Instance(id) => write!(f, "instance {id}"),
        }
    }
}

/// Every setting of a run, resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub app: Option<Set<AppSettings>>,
    pub launch: Set<u64>,
    pub wait: Set<u64>,
    pub test: Set<u64>,
    pub shots: Set<String>,
    pub record: Set<bool>,
    pub video: Set<String>,
    pub parallel: Set<usize>,
    /// Whether a step that acts waits for the app to be idle after it: a
    /// test's `settle off` line turns it off for the rest of that test.
    pub settle: Set<bool>,
    /// The most milliseconds it waits.
    pub settle_timeout: Set<u64>,
    pub vars: Vars,
    /// The time and look the run sets, and where each setting came from.
    pub look: Vec<(Key, Set<String>)>,
    /// The environment `--env` names.
    pub env: Option<Environment>,
    /// The files read, project file first.
    pub files: Vec<PathBuf>,
}

/// The files and environment a run reads settings from.
pub struct Sources<'a> {
    /// A `.slate` test file's app block.
    pub test: Option<&'a Layer>,
    pub project: Option<&'a Layer>,
    pub folder: Option<&'a Layer>,
    /// One person's variable values.
    pub local: Option<&'a Local>,
    /// Looks an environment variable up.
    pub env: &'a dyn Fn(&str) -> Option<String>,
}

impl Sources<'_> {
    fn layers(&self) -> impl Iterator<Item = &Layer> {
        self.test.into_iter().chain(self.project).chain(self.folder)
    }

    /// The flag, else the first file that sets it, else `default`.
    fn pick<T: Clone>(&self, flag: Option<T>, get: impl Fn(&File) -> Option<T>, default: T) -> Set<T> {
        if let Some(value) = flag {
            return Set { value, from: Source::Flag };
        }
        self.layers()
            .find_map(|layer| get(&layer.file).map(|value| Set { value, from: Source::File(layer.path.clone()) }))
            .unwrap_or(Set { value: default, from: Source::Default })
    }

    /// Like `pick`, and the folder of the file it came from.
    fn pick_in<T: Clone>(&self, get: impl Fn(&File) -> Option<T>) -> Option<(T, &Layer)> {
        self.layers().find_map(|layer| get(&layer.file).map(|value| (value, layer)))
    }

    /// Resolves every setting.
    pub fn resolve(&self, flags: &Flags) -> Result<Settings, String> {
        let (look, look_from) = self.look(&flags.look)?;
        let app = self.app(flags, look)?;
        let parallel = self.pick(flags.parallel, |file| file.run.parallel, 1);
        check_parallel(parallel.value).map_err(|problem| format!("--parallel: {problem}"))?;
        Ok(Settings {
            app,
            launch: self.pick(flags.launch, |file| file.timeouts.launch, 30_000),
            wait: self.pick(flags.wait, |file| file.timeouts.wait, 1000),
            test: self.pick(flags.test, |file| file.timeouts.test, 30_000),
            shots: self.pick(flags.shots.clone(), |file| file.run.shots.clone(), "failure".into()),
            record: self.pick(flags.record, |file| file.run.record, false),
            video: self.pick(flags.video.clone(), |file| file.run.video.clone(), "auto".into()),
            parallel,
            settle: self.pick(None, |file| file.run.settle, true),
            settle_timeout: self.pick(None, |file| file.timeouts.settle, slate::steps::SETTLE_TIMEOUT),
            vars: self.vars(&flags.vars)?,
            look: look_from,
            env: self.environment(flags.env.as_deref())?,
            files: self.layers().map(|layer| layer.path.clone()).collect(),
        })
    }

    /// The environment called `name`: the project file's table, the local
    /// file's keys winning. The local file fills only environments the
    /// project file declares, and only the project file declares them.
    fn environment(&self, name: Option<&str>) -> Result<Option<Environment>, String> {
        for layer in self.test.into_iter().chain(self.folder) {
            if !layer.file.env.is_empty() {
                return Err(format!(
                    "{}: environments go in the project's {FILE_NAME}, not beside the tests",
                    layer.path.display()
                ));
            }
        }
        let declared = self.project.map(|project| &project.file.env);
        if let Some(local) = self.local
            && let Some(stray) = local.env.keys().find(|name| !declared.is_some_and(|env| env.contains_key(*name)))
        {
            return Err(format!("{}: [env.{stray}]: no such environment in {FILE_NAME}", local.path.display()));
        }
        let Some(name) = name else {
            return Ok(None);
        };
        let (Some(project), Some(table)) = (self.project, declared.and_then(|env| env.get(name))) else {
            let known: Vec<&str> = declared.into_iter().flat_map(|env| env.keys().map(String::as_str)).collect();
            return Err(format!(
                "--env {name}: no such environment in {FILE_NAME} (it has {})",
                if known.is_empty() { "none".into() } else { known.join(", ") }
            ));
        };
        let local = self.local.and_then(|local| Some(Table { path: &local.path, env: local.env.get(name)? }));
        Environment::resolve(name, Table { path: &project.path, env: table }, local).map(Some)
    }

    /// The time and look: each setting from the flags, else the first file
    /// that sets it.
    pub fn look(&self, flags: &Look) -> Result<(Look, Told), String> {
        let mut look = flags.clone();
        let mut from: BTreeMap<usize, Source> = flags.iter().map(|(key, _)| (key as usize, Source::Flag)).collect();
        for layer in self.layers() {
            let under = layer.file.app.look()?;
            for (key, _) in under.iter() {
                from.entry(key as usize).or_insert_with(|| Source::File(layer.path.clone()));
            }
            look.fill(&under);
        }
        // A time from one place and a zone from another are checked here.
        look.check()?;
        let told = look
            .iter()
            .map(|(key, value)| (key, Set { value: value.to_owned(), from: from[&(key as usize)].clone() }))
            .collect();
        Ok((look, told))
    }

    fn app(&self, flags: &Flags, look: Look) -> Result<Option<Set<AppSettings>>, String> {
        let cwd = match self.project {
            Some(project) => absolute(project.dir()),
            None => std::env::current_dir().map_err(|error| format!("the current folder: {error}"))?,
        };
        let (program, args, from) = match flags.app.split_first() {
            Some((program, args)) => (program.clone(), args.to_vec(), Source::Flag),
            None => {
                let Some((path, layer)) = self.pick_in(|file| file.app.path.clone()) else {
                    return Ok(None);
                };
                // Arguments go with the app that file names, so a per-folder
                // file's arguments never land on the project file's app.
                let args = layer.file.app.args.clone().unwrap_or_default();
                (program_in(&path, layer.dir()), args, Source::File(layer.path.clone()))
            }
        };
        let size = match flags.size {
            Some(size) => Some(size),
            None => self.pick_in(|file| file.app.size.clone()).map(|(size, _)| Size::parse(&size)).transpose()?,
        };
        // The nearest file that says what to seed from wins, `dir` or `instance`.
        let seeded = self.pick_in(|file| file.seed.instance.clone().map(Ok).or_else(|| file.seed.dir.clone().map(Err)));
        let seed = seeded.map(|(seeded, layer)| Seed {
            from: match seeded {
                Ok(id) => SeedFrom::Instance(id),
                Err(dir) => SeedFrom::Dir(absolute(&layer.dir().join(dir))),
            },
            copy: self.pick_in(|file| file.seed.copy).map(|(copy, _)| copy).unwrap_or_default(),
        });
        let mut env = BTreeMap::new();
        // The app block's entries win over the project file's, and those
        // over the per-folder file's.
        for layer in self.layers().collect::<Vec<_>>().into_iter().rev() {
            env.extend(layer.file.app.env.clone().unwrap_or_default());
        }
        let app = AppSettings {
            program,
            args,
            size,
            port: flags.port.or_else(|| self.pick_in(|file| file.app.port).map(|(port, _)| port)),
            shown: self.pick(flags.shown, |file| file.app.shown, false).value,
            reuse: self.pick(flags.reuse, |file| file.app.reuse, false).value,
            env,
            look,
            seed,
            cwd,
        };
        Ok(Some(Set { value: app, from }))
    }

    /// Every declared variable, its value from the first of `--var`, the
    /// local file, the environment and a file's default.
    fn vars(&self, flags: &[(String, String)]) -> Result<Vars, String> {
        let mut vars = Vars::default();
        let mut defaults: BTreeMap<String, Set<String>> = BTreeMap::new();
        // Every variable a file declares, the project file's description
        // and secret flag first.
        for layer in self.layers() {
            for (name, declared) in &layer.file.vars {
                let var = vars.0.entry(name.clone()).or_insert_with(|| Var {
                    description: declared.description.clone(),
                    secret: declared.secret,
                    env: declared.env.clone().unwrap_or_else(|| env_name(name)),
                    value: None,
                });
                // A secret anywhere is a secret.
                var.secret |= declared.secret;
                if let Some(default) = &declared.default {
                    defaults
                        .entry(name.clone())
                        .or_insert_with(|| Set { value: default.clone(), from: Source::File(layer.path.clone()) });
                }
            }
        }
        let unknown = |vars: &Vars, what: String| {
            let known: Vec<&str> = vars.0.keys().map(String::as_str).collect();
            format!(
                "{what}: no such variable in slate.toml (it has {})",
                if known.is_empty() { "none".into() } else { known.join(", ") }
            )
        };
        for (name, value) in flags {
            let Some(var) = vars.0.get_mut(name) else {
                return Err(unknown(&vars, format!("--var {name}")));
            };
            var.value = Some(Set { value: value.clone(), from: Source::Flag });
        }
        if let Some(local) = self.local {
            for (name, value) in &local.vars {
                let Some(var) = vars.0.get_mut(name) else {
                    return Err(unknown(&vars, format!("{}: {name}", local.path.display())));
                };
                if var.value.is_none() {
                    var.value = Some(Set { value: value.clone(), from: Source::File(local.path.clone()) });
                }
            }
        }
        for (name, var) in vars.0.iter_mut().filter(|(_, var)| var.value.is_none()) {
            var.value = (self.env)(&var.env)
                .map(|value| Set { value, from: Source::Env(var.env.clone()) })
                .or_else(|| defaults.remove(name));
        }
        Ok(vars)
    }
}

/// `SLATE_VAR_<NAME>`.
fn env_name(name: &str) -> String {
    format!("SLATE_VAR_{}", name.to_ascii_uppercase())
}

/// A path read from `dir`, or a bare name left for the PATH. A URL stays
/// as it is: it's fetched when the app launches (`builds::fetch_app`).
fn program_in(path: &str, dir: &Path) -> String {
    if crate::builds::is_url(path) {
        path.to_owned()
    } else if path.contains('/') {
        absolute(&dir.join(path)).display().to_string()
    } else {
        path.to_owned()
    }
}

/// `path` from the root, with `.` and `..` folded away.
pub fn absolute(path: &Path) -> PathBuf {
    use std::path::Component;
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// A variable a file declares.
#[derive(Clone, Debug, PartialEq)]
pub struct Var {
    pub description: Option<String>,
    pub secret: bool,
    /// The environment variable that fills it.
    pub env: String,
    pub value: Option<Set<String>>,
}

/// The variables, by name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Vars(pub BTreeMap<String, Var>);

/// What `${…}` names besides variables.
pub type Extra<'a> = &'a [(&'a str, String)];

impl Vars {
    /// Fills each `${name}` in `text` from the variables and `extra`; `$$` is a `$`.
    pub fn expand(&self, text: &str, extra: Extra) -> Result<String, String> {
        self.expand_with(text, extra, |value| value.to_owned())
    }

    /// Like `expand`, inside a JSON document: each value is escaped as the
    /// inside of a JSON string, so lines stay where they were.
    pub fn expand_json(&self, text: &str, extra: Extra) -> Result<String, String> {
        self.expand_with(text, extra, |value| {
            let quoted = serde_json::Value::String(value.to_owned()).to_string();
            quoted[1..quoted.len() - 1].to_owned()
        })
    }

    /// Like `expand_json`, for a `.slate` file: a `${…}` naming no variable
    /// is left for the file's lines to fill from the test's values, as is
    /// `$$`, and a value's `$` is doubled for the file to read as one.
    pub fn expand_slate(&self, text: &str) -> Result<String, String> {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('$') {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            if let Some(after) = rest.strip_prefix("$$") {
                out.push_str("$$");
                rest = after;
                continue;
            }
            let name = rest.strip_prefix("${").and_then(|inner| Some(&inner[..inner.find('}')?]));
            match name {
                Some(name) if self.0.contains_key(name) || BUILT_INS.contains(&name) => {
                    let quoted = serde_json::Value::String(self.value_of(name, &[])?).to_string();
                    out.push_str(&quoted[1..quoted.len() - 1].replace('$', "$$"));
                    rest = &rest[name.len() + 3..];
                }
                _ => {
                    out.push('$');
                    rest = &rest[1..];
                }
            }
        }
        out.push_str(rest);
        Ok(out)
    }

    fn expand_with(&self, text: &str, extra: Extra, escape: impl Fn(&str) -> String) -> Result<String, String> {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('$') {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            if let Some(after) = rest.strip_prefix("$$") {
                out.push('$');
                rest = after;
                continue;
            }
            let Some(inner) = rest.strip_prefix("${") else {
                out.push('$');
                rest = &rest[1..];
                continue;
            };
            let end = inner.find('}').ok_or_else(|| format!("${{ without a closing }} in {:?}", self.redact(text)))?;
            let name = &inner[..end];
            out.push_str(&escape(&self.value_of(name, extra)?));
            rest = &inner[end + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }

    fn value_of(&self, name: &str, extra: Extra) -> Result<String, String> {
        if let Some((_, value)) = extra.iter().find(|(key, _)| *key == name) {
            return Ok(value.clone());
        }
        let Some(var) = self.0.get(name) else {
            return Err(if BUILT_INS.contains(&name) {
                format!("${{{name}}} is only filled in for an app slate launches")
            } else {
                format!("${{{name}}}: no such variable; declare it under [vars.{name}] in slate.toml")
            });
        };
        var.value.as_ref().map(|set| set.value.clone()).ok_or_else(|| {
            format!(
                "${{{name}}} has no value: give --var {name}=…, put it in {LOCAL_NAME}, set ${}, or give it a default in slate.toml",
                var.env
            )
        })
    }

    /// `text` with every secret's value swapped for `***`, the longest
    /// first so one inside another doesn't leave a piece showing.
    pub fn redact(&self, text: &str) -> String {
        let mut secrets: Vec<&str> = self
            .0
            .values()
            .filter(|var| var.secret)
            .filter_map(|var| var.value.as_ref().map(|set| set.value.as_str()))
            .filter(|value| !value.is_empty())
            .collect();
        secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
        secrets.iter().fold(text.to_owned(), |text, value| text.replace(value, HIDDEN))
    }

    /// Whether any secret has a value, so text may need `redact`.
    pub fn has_secrets(&self) -> bool {
        self.0.values().any(|var| var.secret && var.value.is_some())
    }
}

/// The files a run reads: the app block of `test` when it's a `.slate`
/// file, `--config` or the nearest `slate.toml`, and the per-folder file
/// beside `test`.
pub struct Layers {
    pub test: Option<Layer>,
    pub project: Option<Layer>,
    pub folder: Option<Layer>,
    pub local: Option<Local>,
}

impl Layers {
    pub fn read(explicit: Option<&Path>, test: Option<&Path>) -> Result<Self, String> {
        let project = match explicit {
            Some(path) => Some(path.to_owned()),
            None => find_project(&std::env::current_dir().map_err(|error| format!("the current folder: {error}"))?),
        };
        let folder = test.and_then(|test| folder_file(test, project.as_deref()));
        // Beside the project file, or here when there's none.
        let local_dir = match &project {
            Some(project) => project.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new(".")),
            None => Path::new("."),
        };
        Ok(Self {
            test: test.and_then(crate::lang::app_layer),
            project: project.as_deref().map(Layer::read).transpose()?,
            folder: folder.as_deref().map(Layer::read).transpose()?,
            local: Local::find(local_dir)?,
        })
    }

    pub fn sources<'a>(&'a self, env: &'a dyn Fn(&str) -> Option<String>) -> Sources<'a> {
        Sources {
            test: self.test.as_ref(),
            project: self.project.as_ref(),
            folder: self.folder.as_ref(),
            local: self.local.as_ref(),
            env,
        }
    }
}

/// The time and look of a launch that reads nothing else from slate.toml
/// (`slate shoot` and `slate connect`): the flags, then the `[app]` of
/// `--config`, or of the nearest slate.toml here or above.
pub fn look(explicit: Option<&Path>, flags: &Look) -> Result<Look, String> {
    let project = match explicit {
        Some(path) => Some(path.to_owned()),
        None => find_project(&std::env::current_dir().map_err(|error| format!("the current folder: {error}"))?),
    };
    let project = project.as_deref().map(Layer::read).transpose()?;
    let env = |_: &str| None;
    let sources = Sources { test: None, project: project.as_ref(), folder: None, local: None, env: &env };
    Ok(sources.look(flags)?.0)
}

/// Resolves the settings for a run of `tests` (all of them must agree on
/// the app: per-folder files that name different apps run apart).
pub fn settings(explicit: Option<&Path>, tests: &[PathBuf], flags: &Flags) -> Result<Settings, String> {
    let env = |name: &str| std::env::var(name).ok();
    let mut first: Option<(Settings, Option<PathBuf>)> = None;
    let tests: Vec<Option<&Path>> =
        if tests.is_empty() { vec![None] } else { tests.iter().map(|test| Some(test.as_path())).collect() };
    for test in tests {
        let settings = Layers::read(explicit, test)?.sources(&env).resolve(flags)?;
        match &first {
            None => first = Some((settings, test.map(Path::to_owned))),
            Some((settings_first, test_first)) => {
                if settings_first.app.as_ref().map(|set| &set.value) != settings.app.as_ref().map(|set| &set.value) {
                    return Err(format!(
                        "{} and {} launch different apps (their app blocks or their folders' slate.toml differ); run them apart",
                        test_first.as_deref().unwrap_or(Path::new("?")).display(),
                        test.unwrap_or(Path::new("?")).display()
                    ));
                }
            }
        }
    }
    Ok(first.expect("at least one").0)
}

/// Variables for one test file: its own folder's file may declare more.
pub fn vars_for(explicit: Option<&Path>, test: &Path, flags: &Flags) -> Result<Vars, String> {
    let env = |name: &str| std::env::var(name).ok();
    Layers::read(explicit, Some(test))?.sources(&env).vars(&flags.vars)
}

/// `name=value`, for `--var`.
pub fn parse_var(text: &str) -> Result<(String, String), String> {
    let (name, value) = text.split_once('=').ok_or_else(|| format!("{text:?} should look like name=value"))?;
    check_var_name(name)?;
    Ok((name.to_owned(), value.to_owned()))
}

/// `slate config`: every setting, where it came from, and the variables,
/// secrets hidden.
pub fn describe(settings: &Settings) -> String {
    let mut lines = Vec::new();
    if settings.files.is_empty() {
        lines.push(format!("no {FILE_NAME} found here or above"));
    } else {
        for file in &settings.files {
            lines.push(format!("read {}", file.display()));
        }
    }
    let mut line = |name: &str, value: String, from: &Source| lines.push(format!("{name:<10} {value}  ({from})"));
    match &settings.app {
        Some(Set { value: app, from }) => {
            let mut run = vec![app.program.clone()];
            run.extend(app.args.iter().cloned());
            line("app", run.join(" "), from);
            let size = app.size.map_or("the app's own".into(), |size| size.to_string());
            line("size", size, from);
            line("port", app.port.map_or("any free".into(), |port| port.to_string()), from);
            line("shown", app.shown.to_string(), from);
            line("reuse", app.reuse.to_string(), from);
            for (name, value) in &app.env {
                line("env", format!("{name}={}", settings.vars.redact(value)), from);
            }
            if let Some(seed) = &app.seed {
                let copy = match seed.copy {
                    SeedCopy::Each => "before each launch",
                    SeedCopy::Once => "the first time only",
                };
                line("seed", format!("{} ({copy})", seed.from), from);
            }
            line("cwd", app.cwd.display().to_string(), from);
        }
        None => line("app", "none: give one after -- or set app.path".into(), &Source::Default),
    }
    for key in Key::ALL {
        match settings.look.iter().find(|(set, _)| *set == key) {
            Some((_, set)) => line(key.name(), set.value.clone(), &set.from),
            None => line(key.name(), "the device's".into(), &Source::Default),
        }
    }
    line("launch", format!("{} ms", settings.launch.value), &settings.launch.from);
    line("wait", format!("{} ms", settings.wait.value), &settings.wait.from);
    line("test", format!("{} ms", settings.test.value), &settings.test.from);
    line("shots", settings.shots.value.clone(), &settings.shots.from);
    line("record", settings.record.value.to_string(), &settings.record.from);
    line("video", settings.video.value.clone(), &settings.video.from);
    line("parallel", settings.parallel.value.to_string(), &settings.parallel.from);
    line("settle", settings.settle.value.to_string(), &settings.settle.from);
    line("settle for", format!("{} ms", settings.settle_timeout.value), &settings.settle_timeout.from);
    if let Some(env) = &settings.env {
        lines.push(env.describe());
    }
    for (name, var) in &settings.vars.0 {
        let value = match &var.value {
            None => format!("(no value; set ${})", var.env),
            Some(_) if var.secret => HIDDEN.into(),
            Some(set) => format!("{:?}", set.value),
        };
        let from = var.value.as_ref().map_or(Source::Default, |set| set.from.clone());
        let about = var.description.as_deref().map(|text| format!(" — {text}")).unwrap_or_default();
        lines.push(format!("var {name} = {value}  ({from}){about}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(path: &str, text: &str) -> Layer {
        Layer { path: PathBuf::from(path), file: File::parse(text).unwrap() }
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn resolve(project: Option<&Layer>, folder: Option<&Layer>, flags: &Flags) -> Settings {
        Sources { test: None, project, folder, local: None, env: &no_env }.resolve(flags).unwrap()
    }

    const PROJECT: &str = r#"
        [app]
        path = "target/debug/hello"
        args = ["--data", "${data}"]
        size = "1280x820"
        reuse = true
        env = { MODE = "test", LEVEL = "1" }
        [timeouts]
        launch = 9000
        [seed]
        dir = "fixtures/seed"
        copy = "once"
        [run]
        shots = "every"
        parallel = 3
        [vars.user]
        description = "Who signs in"
        default = "ada"
        [vars.password]
        secret = true
        env = "TEST_PASSWORD"
    "#;

    #[test]
    fn a_file_reads_every_section() {
        let file = File::parse(PROJECT).unwrap();
        assert_eq!(file.app.path.as_deref(), Some("target/debug/hello"));
        assert_eq!(file.seed.copy, Some(SeedCopy::Once));
        assert_eq!(file.run.parallel, Some(3));
        assert!(file.vars["password"].secret);
        assert_eq!(File::parse("").unwrap(), File::default());
    }

    #[test]
    fn a_bad_file_says_what_is_wrong() {
        assert!(File::parse("[app]\npath = 3").unwrap_err().contains("path"));
        assert!(File::parse("[app]\nwindow = 1").unwrap_err().contains("window"), "unknown keys are caught");
        assert!(File::parse("[app]\nsize = \"big\"").unwrap_err().contains("app.size"));
        assert!(File::parse("[run]\nshots = \"sometimes\"").unwrap_err().contains("failure, every, never"));
        assert!(File::parse("[run]\nparallel = 11").unwrap_err().contains("1 to 10"));
        assert!(File::parse("[run]\nparallel = 0").is_err());
        assert!(File::parse("[vars.data]").unwrap_err().contains("slate's own"));
        assert!(File::parse("[vars.\"a-b\"]").is_err());
        assert!(File::parse("[seed]\ncopy = \"twice\"").is_err());
        let both = File::parse("[seed]\ndir = \"a\"\ninstance = \"b\"").unwrap_err();
        assert!(both.contains("not both"), "{both}");
        for id in ["", "../x", "a/b"] {
            let problem = File::parse(&format!("[seed]\ninstance = \"{id}\"")).unwrap_err();
            assert!(problem.contains("seed.instance"), "{id}: {problem}");
        }
    }

    #[test]
    fn the_time_and_look_come_setting_by_setting_from_the_nearest_place() {
        let project = layer(
            "/p/slate.toml",
            "[app]\npath = \"a\"\ntime = 2026-03-14T09:26:00\nzone = \"Europe/Berlin\"\nappearance = \"light\"\ntext_size = 2\n",
        );
        let block = layer("/p/t/t.slate", "[app]\nappearance = \"dark\"\nlocale = \"fr\"\n");
        let mut flags = Flags::default();
        flags.look.set(Key::Locale, "de-DE").unwrap();
        let sources = Sources { test: Some(&block), project: Some(&project), folder: None, local: None, env: &no_env };
        let settings = sources.resolve(&flags).unwrap();
        let look = settings.app.as_ref().unwrap().value.look.clone();
        assert_eq!(
            look.values().map(|(_, value)| value).collect::<Vec<_>>(),
            ["2026-03-14T09:26:00", "Europe/Berlin", "dark", "2", "de-DE"]
        );
        let told = describe(&settings);
        for (name, value) in [("appearance", "dark"), ("accent", "the device's"), ("text_size", "2")] {
            assert!(told.lines().any(|line| line.starts_with(name) && line.contains(value)), "{name}: {told}");
        }
        assert!(told.contains("/p/t/t.slate") && told.contains("command line"), "{told}");
    }

    #[test]
    fn a_bad_time_or_look_names_its_key() {
        for (text, said) in [
            ("time = 2026-03-14T09:26:00+01:00", "without an offset"),
            ("time = \"2026-03-14\"", "app.time"),
            ("zone = \"Mars/Base\"", "app.zone"),
            ("text_size = \"big\"", "app.text_size"),
            ("locale = \"de_DE\"", "de-DE"),
            ("time = 2026-03-29T02:30:00\nzone = \"Europe/Berlin\"", "doesn't exist"),
        ] {
            let problem = File::parse(&format!("[app]\n{text}")).unwrap_err();
            assert!(problem.contains(said), "{text}: {problem}");
        }
    }

    #[test]
    fn the_project_file_sets_what_flags_leave() {
        let project = layer("/p/slate.toml", PROJECT);
        let settings = resolve(Some(&project), None, &Flags::default());
        let app = settings.app.unwrap();
        assert_eq!(app.from, Source::File("/p/slate.toml".into()));
        assert_eq!(app.value.program, "/p/target/debug/hello", "read from the file's folder");
        assert_eq!(app.value.args, ["--data", "${data}"]);
        assert_eq!(app.value.size, Some(Size { width: 1280., height: 820. }));
        assert!(app.value.reuse && !app.value.shown);
        assert_eq!(app.value.cwd, PathBuf::from("/p"));
        assert_eq!(app.value.seed, Some(Seed { from: SeedFrom::Dir("/p/fixtures/seed".into()), copy: SeedCopy::Once }));
        assert_eq!((settings.launch.value, settings.wait.value, settings.test.value), (9000, 1000, 30_000));
        assert_eq!(settings.wait.from, Source::Default);
        assert_eq!((settings.shots.value.as_str(), settings.parallel.value), ("every", 3));
    }

    #[test]
    fn the_nearest_file_says_what_to_seed_from() {
        let project = layer("/p/slate.toml", "[app]\npath = \"a\"\n[seed]\ninstance = \"hello-0a-0\"\n");
        let folder = layer("/p/t/slate.toml", "[seed]\ndir = \"data\"\n");
        let seed = |folder| resolve(Some(&project), folder, &Flags::default()).app.unwrap().value.seed.unwrap();
        assert_eq!(seed(None).from, SeedFrom::Instance("hello-0a-0".into()));
        // The project file is nearer than a test folder's, as for `dir`.
        assert_eq!(seed(Some(&folder)).from, SeedFrom::Instance("hello-0a-0".into()));
    }

    #[test]
    fn steps_settle_unless_a_file_turns_it_off() {
        let settings = resolve(None, None, &Flags::default());
        assert_eq!(settings.settle, Set { value: true, from: Source::Default });
        assert_eq!(settings.settle_timeout.value, slate::steps::SETTLE_TIMEOUT);

        let project = layer("/p/slate.toml", "[run]\nsettle = false\n[timeouts]\nsettle = 500");
        let settings = resolve(Some(&project), None, &Flags::default());
        assert_eq!(settings.settle, Set { value: false, from: Source::File("/p/slate.toml".into()) });
        assert_eq!(settings.settle_timeout.value, 500);

        let folder = layer("/p/tests/slate.toml", "[run]\nsettle = true");
        assert!(!resolve(Some(&project), Some(&folder), &Flags::default()).settle.value, "the project wins");
        assert!(resolve(None, Some(&folder), &Flags::default()).settle.value);
        assert!(File::parse("[run]\nsettle = \"off\"").unwrap_err().contains("settle"));

        let text = describe(&resolve(Some(&project), None, &Flags::default()));
        assert!(text.contains("settle     false  (/p/slate.toml)"), "{text}");
        assert!(text.contains("settle for 500 ms  (/p/slate.toml)"), "{text}");
    }

    #[test]
    fn flags_win_over_both_files() {
        let project = layer("/p/slate.toml", PROJECT);
        let folder = layer("/p/tests/slate.toml", "[timeouts]\nlaunch = 5\n[run]\nparallel = 2");
        let flags = Flags {
            app: vec!["other".into(), "-v".into()],
            size: Some(Size { width: 10., height: 20. }),
            reuse: Some(false),
            launch: Some(1),
            parallel: Some(5),
            shots: Some("never".into()),
            ..Flags::default()
        };
        let settings = resolve(Some(&project), Some(&folder), &flags);
        let app = settings.app.unwrap().value;
        assert_eq!((app.program.as_str(), app.args.as_slice()), ("other", ["-v".to_owned()].as_slice()));
        assert_eq!(app.size, Some(Size { width: 10., height: 20. }));
        assert!(!app.reuse);
        assert_eq!((settings.launch.value, settings.launch.from), (1, Source::Flag));
        assert_eq!(settings.parallel.value, 5);
        assert_eq!(settings.shots.value, "never");
    }

    #[test]
    fn a_slate_file_s_app_block_wins_over_both_files_and_flags_over_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.slate");
        let text = "app {\n  run \"bin/app\" \"--sample\"\n  size 800x500\n  env MODE \"block\"\n}\ntest \"t\" {\n}\n";
        std::fs::write(&path, text).unwrap();
        let test = crate::lang::app_layer(&path).unwrap();
        let project = layer("/p/slate.toml", PROJECT);
        let sources = Sources { test: Some(&test), project: Some(&project), folder: None, local: None, env: &no_env };
        let settings = sources.resolve(&Flags::default()).unwrap();
        let app = settings.app.unwrap();
        assert_eq!(app.from, Source::File(path.clone()));
        assert_eq!(app.value.program, absolute(&dir.path().join("bin/app")).display().to_string());
        assert_eq!(app.value.args, ["--sample"]);
        assert_eq!(app.value.size, Some(Size { width: 800., height: 500. }));
        assert_eq!(app.value.env["MODE"], "block");
        assert_eq!(settings.launch.value, 9000, "what the block leaves comes from slate.toml");
        let flags = Flags { app: vec!["other".into()], ..Flags::default() };
        assert_eq!(sources.resolve(&flags).unwrap().app.unwrap().value.program, "other");
        // A block without run leaves the app, and its arguments, to slate.toml.
        std::fs::write(&path, "app {\n  size 10x10\n}\ntest \"t\" {\n}\n").unwrap();
        let test = crate::lang::app_layer(&path).unwrap();
        let sources = Sources { test: Some(&test), project: Some(&project), folder: None, local: None, env: &no_env };
        let app = sources.resolve(&Flags::default()).unwrap().app.unwrap().value;
        assert_eq!((app.program.as_str(), app.args[0].as_str()), ("/p/target/debug/hello", "--data"));
        assert_eq!(app.size, Some(Size { width: 10., height: 10. }));
    }

    #[test]
    fn the_folder_file_fills_only_what_the_project_file_leaves() {
        let project = layer("/p/slate.toml", PROJECT);
        let folder = layer(
            "/p/tests/slate.toml",
            "[app]\nsize = \"10x10\"\nport = 7700\nenv = { MODE = \"folder\", EXTRA = \"x\" }\n[timeouts]\nlaunch = 5\nwait = 50\n[run]\nrecord = true",
        );
        let settings = resolve(Some(&project), Some(&folder), &Flags::default());
        let app = settings.app.unwrap().value;
        assert_eq!(app.size, Some(Size { width: 1280., height: 820. }), "the project file's size stands");
        assert_eq!(app.port, Some(7700));
        assert_eq!(app.env["MODE"], "test");
        assert_eq!(app.env["EXTRA"], "x");
        assert_eq!(settings.launch.value, 9000);
        assert_eq!((settings.wait.value, settings.wait.from), (50, Source::File("/p/tests/slate.toml".into())));
        assert!(settings.record.value);
    }

    #[test]
    fn a_folder_file_alone_can_name_the_app_with_its_own_arguments() {
        let project = layer("/p/slate.toml", "[timeouts]\nwait = 5");
        let folder = layer("/p/tests/slate.toml", "[app]\npath = \"../bin/app\"\nargs = [\"-x\"]");
        let app = resolve(Some(&project), Some(&folder), &Flags::default()).app.unwrap().value;
        assert_eq!(app.program, "/p/bin/app");
        assert_eq!(app.args, ["-x"]);
        let bare = layer("/p/slate.toml", "[app]\npath = \"hello\"");
        assert_eq!(resolve(Some(&bare), None, &Flags::default()).app.unwrap().value.program, "hello", "on the PATH");
        assert!(resolve(None, None, &Flags::default()).app.is_none());
        let url = layer("/p/slate.toml", "[app]\npath = \"https://x.com/builds/hello\"");
        let program = resolve(Some(&url), None, &Flags::default()).app.unwrap().value.program;
        assert_eq!(program, "https://x.com/builds/hello", "a URL is fetched at launch, not read from the folder");
    }

    #[test]
    fn variables_come_from_flags_then_the_local_file_then_the_environment_then_defaults() {
        let project = layer("/p/slate.toml", PROJECT);
        let folder = layer(
            "/p/t/slate.toml",
            "[vars.user]\ndefault = \"bob\"\n[vars.password]\ndefault = \"folder-pw\"\n[vars.host]\ndefault = \"h\"",
        );
        let env = |name: &str| match name {
            "TEST_PASSWORD" => Some("env-pw".to_owned()),
            "SLATE_VAR_HOST" => Some("env-host".to_owned()),
            _ => None,
        };
        let value = |vars: &Vars, name: &str| vars.0[name].value.as_ref().unwrap().clone();
        let sources = Sources { test: None, project: Some(&project), folder: Some(&folder), local: None, env: &env };
        let vars = sources.resolve(&Flags::default()).unwrap().vars;
        assert_eq!(value(&vars, "user").value, "ada", "the project's default beats the folder's");
        assert_eq!(value(&vars, "password").from, Source::Env("TEST_PASSWORD".into()), "the env beats defaults");
        assert_eq!(value(&vars, "host").value, "env-host", "SLATE_VAR_<NAME> when it names none");
        assert_eq!(vars.0["user"].description.as_deref(), Some("Who signs in"));

        let local =
            Local::parse(Path::new("/p/slate.local.toml"), "[vars]\npassword = \"mine\"\nuser = \"me\"").unwrap();
        let with_local = Sources { test: None, project: Some(&project), folder: None, local: Some(&local), env: &env };
        let vars = with_local.resolve(&Flags::default()).unwrap().vars;
        assert_eq!(
            value(&vars, "password"),
            Set { value: "mine".into(), from: Source::File("/p/slate.local.toml".into()) }
        );
        let flags = Flags { vars: vec![("user".into(), "cy".into())], ..Flags::default() };
        let vars = with_local.resolve(&flags).unwrap().vars;
        assert_eq!(value(&vars, "user").value, "cy", "--var beats the local file");

        let typo = Flags { vars: vec![("usr".into(), "x".into())], ..Flags::default() };
        assert!(with_local.resolve(&typo).unwrap_err().contains("password, user"));
        let stray = Local::parse(Path::new("/p/slate.local.toml"), "[vars]\nusr = \"x\"").unwrap();
        let sources = Sources { test: None, project: Some(&project), folder: None, local: Some(&stray), env: &env };
        assert!(
            sources.resolve(&Flags::default()).unwrap_err().starts_with("/p/slate.local.toml: usr: no such variable")
        );
        assert!(Local::parse(Path::new("l.toml"), "user = \"x\"").unwrap_err().contains("l.toml"));
    }

    #[test]
    fn an_environment_comes_from_the_project_file_and_the_local_file_fills_it() {
        let project = layer(
            "/p/slate.toml",
            "[env.first-launch]\ndevice = { simulator = \"iPhone 16\" }\napp = \"com.x\"\n\
             permissions = { camera = \"not-asked\" }\n[env.denied]\napp = \"com.x\"",
        );
        let local = Local::parse(
            Path::new("/p/slate.local.toml"),
            "[env.first-launch]\ndevice = { simulator = \"MINE\" }\n[env.denied]\ndevice = { android = \"emu-1\" }",
        )
        .unwrap();
        let sources = |local| Sources { test: None, project: Some(&project), folder: None, local, env: &no_env };
        let env = |sources: Sources, name: &str| sources.resolve(&Flags { env: Some(name.into()), ..Flags::default() });
        assert_eq!(sources(Some(&local)).resolve(&Flags::default()).unwrap().env, None, "none without --env");
        let first = env(sources(Some(&local)), "first-launch").unwrap().env.unwrap();
        assert_eq!(first.device.value, crate::env::Device::Simulator("MINE".into()));
        assert_eq!(first.device.from, Source::File("/p/slate.local.toml".into()));
        assert_eq!(first.app.from, Source::File("/p/slate.toml".into()));
        let denied = env(sources(Some(&local)), "denied").unwrap().env.unwrap();
        assert_eq!(denied.device.value, crate::env::Device::Android("emu-1".into()));
        // Without the local file, denied has no device, and only a run that uses it says so.
        assert!(env(sources(None), "denied").unwrap_err().contains("device is required"));
        assert!(env(sources(None), "first-launch").is_ok());
        assert!(
            env(sources(None), "nope")
                .unwrap_err()
                .contains("--env nope: no such environment in slate.toml (it has denied, first-launch)")
        );
        assert!(describe(&env(sources(Some(&local)), "first-launch").unwrap()).contains("env first-launch"));

        let stray = Local::parse(Path::new("/p/slate.local.toml"), "[env.mine]\napp = \"com.x\"").unwrap();
        assert!(
            sources(Some(&stray)).resolve(&Flags::default()).unwrap_err()
                == "/p/slate.local.toml: [env.mine]: no such environment in slate.toml"
        );
        let folder = layer("/p/t/slate.toml", "[env.near]\napp = \"com.x\"");
        let beside = Sources { test: None, project: Some(&project), folder: Some(&folder), local: None, env: &no_env };
        assert!(beside.resolve(&Flags::default()).unwrap_err().contains("environments go in the project's slate.toml"));
        // A table is checked when its file is read.
        assert!(
            File::parse("[env.a]\npermissions = { camera = \"provisional\" }")
                .unwrap_err()
                .contains("notifications only")
        );
        assert!(
            Local::parse(Path::new("l.toml"), "[env.a]\npermissions = { cam = \"granted\" }")
                .unwrap_err()
                .starts_with("l.toml: env.a.permissions")
        );
    }

    #[test]
    fn the_local_file_is_read_beside_the_project_file_and_said_when_git_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Local::find(dir.path()).unwrap(), None);
        std::fs::write(dir.path().join(LOCAL_NAME), "[vars]\nuser = \"me\"\n").unwrap();
        let local = Local::find(dir.path()).unwrap().unwrap();
        assert_eq!(local.vars["user"], "me");
        let git = |args: &[&str]| {
            std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success()
        };
        assert!(!git_tracks(&local.path), "outside a repository");
        if git(&["init", "-q"]) {
            assert!(git_tracks(&local.path));
            std::fs::write(dir.path().join(".gitignore"), format!("{LOCAL_NAME}\n")).unwrap();
            assert!(!git_tracks(&local.path));
        }
    }

    fn vars() -> Vars {
        let project = layer("/p/slate.toml", PROJECT);
        let env = |name: &str| (name == "TEST_PASSWORD").then(|| "hunter2\"x".to_owned());
        Sources { test: None, project: Some(&project), folder: None, local: None, env: &env }
            .resolve(&Flags::default())
            .unwrap()
            .vars
    }

    #[test]
    fn expand_fills_variables_and_slate_s_own_names() {
        let vars = vars();
        assert_eq!(
            vars.expand("as ${user} on ${port}, $$5 $x", &[("port", "7600".into())]).unwrap(),
            "as ada on 7600, $5 $x"
        );
        assert!(vars.expand("${nope}", &[]).unwrap_err().contains("[vars.nope]"));
        assert!(vars.expand("${data}", &[]).unwrap_err().contains("only filled in"));
        assert!(vars.expand("${user", &[]).unwrap_err().contains("closing"));
        let json = vars.expand_json(r#"[{"type": "${password}"}]"#, &[]).unwrap();
        assert_eq!(json, r#"[{"type": "hunter2\"x"}]"#, "escaped inside the JSON string");
        let mut empty = vars.clone();
        empty.0.get_mut("user").unwrap().value = None;
        assert!(empty.expand("${user}", &[]).unwrap_err().contains("SLATE_VAR_USER"));
    }

    #[test]
    fn a_slate_file_keeps_what_its_lines_fill() {
        let mut vars = vars();
        vars.0.get_mut("user").unwrap().value.as_mut().unwrap().value = "a$b".into();
        assert_eq!(
            vars.expand_slate("as ${user}: ${password} ${row.id} $$5 $x ${open").unwrap(),
            "as a$$b: hunter2\\\"x ${row.id} $$5 $x ${open",
            "a value's $ doubled and its quote escaped, for the parser to read once"
        );
        assert!(vars.expand_slate("${data}").unwrap_err().contains("only filled in"));
        let mut empty = vars.clone();
        empty.0.get_mut("user").unwrap().value = None;
        assert!(empty.expand_slate("${user}").unwrap_err().contains("SLATE_VAR_USER"));
    }

    #[test]
    fn secrets_are_hidden_from_text_and_from_slate_config() {
        let vars = vars();
        assert!(vars.has_secrets());
        assert_eq!(vars.redact("typed hunter2\"x as ada"), "typed *** as ada");
        let project = layer("/p/slate.toml", PROJECT);
        let env = |name: &str| (name == "TEST_PASSWORD").then(|| "hunter2".to_owned());
        let settings = Sources { test: None, project: Some(&project), folder: None, local: None, env: &env }
            .resolve(&Flags::default())
            .unwrap();
        let text = describe(&settings);
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("var password = ***  ($TEST_PASSWORD)"), "{text}");
        assert!(text.contains("var user = \"ada\"  (/p/slate.toml) — Who signs in"), "{text}");
        assert!(text.contains("parallel   3  (/p/slate.toml)"), "{text}");
        assert!(text.contains("wait       1000 ms  (default)"), "{text}");
    }

    #[test]
    fn files_are_found_above_and_beside_the_tests() {
        let root = tempfile::tempdir().unwrap();
        let tests = root.path().join("tests/login");
        std::fs::create_dir_all(&tests).unwrap();
        std::fs::write(root.path().join(FILE_NAME), "").unwrap();
        assert_eq!(find_project(&tests), Some(root.path().join(FILE_NAME)));
        let project = find_project(&tests);
        assert_eq!(folder_file(&tests.join("a.json"), project.as_deref()), None);
        std::fs::write(tests.join(FILE_NAME), "").unwrap();
        assert_eq!(folder_file(&tests.join("a.json"), project.as_deref()), Some(tests.join(FILE_NAME)));
        let beside = root.path().join("a.json");
        assert_eq!(folder_file(&beside, project.as_deref()), None, "the project file isn't a folder file");
    }

    #[test]
    fn var_flags_read_name_equals_value() {
        assert_eq!(parse_var("user=a=b").unwrap(), ("user".into(), "a=b".into()));
        assert!(parse_var("user").is_err());
        assert!(parse_var("port=1").is_err(), "slate's own name");
    }
}
