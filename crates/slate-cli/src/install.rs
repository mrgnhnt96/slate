//! A build in any format onto any device (`docs/environments.md`, "Build
//! formats"): one path from the file a project gives to what the device
//! installs, used by `slate install`, an env's `build` and the `[app]` path.
//!
//! A `.zip`, `.tar.gz` or `.dmg` is unpacked once into
//! `$SLATE_HOME/builds/unpacked/<sha256>/`, kept while the archive's SHA-256
//! is the same, and the `.apk`, `.aab`, `.apks`, `.app` or `.ipa` in it is the
//! build. On the simulator an `.ipa` is unzipped to its `Payload/*.app`, and
//! an app built for iPhone (`vtool` says `platform IOS`) is converted by the
//! `ios-sim-release.sh` the binary carries, unpacked into
//! `$SLATE_HOME/tools/<version>/`. On Android an `.aab` is made into the
//! device's APKs with `bundletool build-apks --connected-device`, and an
//! `.apks` installed with `bundletool install-apks`. On the Mac the build is
//! the app's executable, `<app>/Contents/MacOS/<CFBundleExecutable>`: nothing
//! is copied into `/Applications`.
//!
//! Whatever comes out of an archive or a conversion goes to a folder beside
//! its final one and is moved into place when it's whole, so a folder that's
//! there is a finished one.

use std::path::{Path, PathBuf};

use crate::builds::{Cache, Problem};
use crate::connect::{Link, Tools};

/// Where slate keeps what it made of a build, under the builds cache.
const UNPACKED: &str = "unpacked";
/// What slate makes of an unpacked build (an `.ipa`'s app, the simulator's
/// copy, a device's APKs), inside its folder, out of the way of the search
/// for the build.
const MADE: &str = ".slate";

/// The device a build goes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Device {
    /// An adb device, by serial; the only one when `None`.
    Android(Option<String>),
    /// A simulator, by udid.
    Simulator(String),
    /// A real iPhone, by udid.
    Iphone(String),
    Mac,
}

impl Device {
    /// The device a connection reaches.
    pub fn of(link: &Link) -> Self {
        match link {
            Link::Android { serial, .. } => Self::Android(serial.clone()),
            Link::Simulator { device, .. } => Self::Simulator(device.clone()),
            Link::Ios { udid, .. } => Self::Iphone(udid.clone()),
            Link::Mac { .. } => Self::Mac,
        }
    }

    /// What this device takes, said after "build <path> isn't one ".
    fn takes(&self) -> &'static str {
        match self {
            Self::Android(_) => "an Android device installs: an .apk, .aab or .apks, or a .zip or .tar.gz of one",
            Self::Simulator(_) => "a simulator installs: an .app or .ipa, or a .zip or .tar.gz of one",
            Self::Iphone(_) => "an iPhone installs: an .app or .ipa signed for the phone, or a .zip or .tar.gz of one",
            Self::Mac => "the Mac launches: an .app, or a .zip, .tar.gz or .dmg of one",
        }
    }

    /// The builds an archive must hold for this device.
    fn wants(&self) -> &'static str {
        match self {
            Self::Android(_) => ".apk, .aab or .apks",
            Self::Simulator(_) | Self::Iphone(_) => ".app or .ipa",
            Self::Mac => ".app",
        }
    }

    /// The kinds of build this device installs, inside an archive or not.
    fn kinds(&self) -> &'static [Kind] {
        match self {
            Self::Android(_) => &[Kind::Apk, Kind::Aab, Kind::Apks],
            Self::Simulator(_) | Self::Iphone(_) => &[Kind::App, Kind::Ipa],
            Self::Mac => &[Kind::App],
        }
    }
}

impl std::fmt::Display for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Android(Some(serial)) => write!(f, "{serial}"),
            Self::Android(None) => f.write_str("the adb device"),
            Self::Simulator(udid) => write!(f, "simulator {udid}"),
            Self::Iphone(udid) => write!(f, "iPhone {udid}"),
            Self::Mac => f.write_str("the Mac"),
        }
    }
}

/// A build's format, by its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Apk,
    Aab,
    Apks,
    App,
    Ipa,
    Zip,
    TarGz,
    Dmg,
}

impl Kind {
    /// The format `path`'s name says, `None` for any other file.
    pub fn of(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        let (_, extension) = name.rsplit_once('.')?;
        Some(match extension {
            "apk" => Self::Apk,
            "aab" => Self::Aab,
            "apks" => Self::Apks,
            "app" => Self::App,
            "ipa" => Self::Ipa,
            "zip" => Self::Zip,
            "tgz" => Self::TarGz,
            "gz" if name.ends_with(".tar.gz") => Self::TarGz,
            "dmg" => Self::Dmg,
            _ => return None,
        })
    }

    fn archive(self) -> bool {
        matches!(self, Self::Zip | Self::TarGz | Self::Dmg)
    }
}

/// A build, made ready for a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    /// The build as given, on this machine.
    pub given: PathBuf,
    /// The SHA-256 of the build as given: the file's, or an `.app`'s files'.
    pub sha256: String,
    /// What the device installs: an `.apk`, `.aab`, `.apks`, `.ipa` or
    /// `.app`, out of the archive and made for the device. On the Mac, the
    /// app's executable.
    pub path: PathBuf,
    pub kind: Kind,
    /// An iPhone build converted for the simulator.
    pub converted: bool,
    /// What's worth saying of the build, such as that slate can't reach a
    /// server in it.
    pub notes: Vec<String>,
}

/// Makes builds ready for devices, keeping what it unpacks in `builds`
/// (`$SLATE_HOME/builds`), and tools it carries beside it.
pub struct Maker<'a> {
    builds: PathBuf,
    tools: &'a mut dyn Tools,
    /// How bundletool is run; found when it's needed.
    bundletool: Option<Vec<String>>,
}

impl<'a> Maker<'a> {
    pub fn new(builds: PathBuf, tools: &'a mut dyn Tools) -> Self {
        Self { builds, tools, bundletool: None }
    }

    /// The maker for `$SLATE_HOME/builds`.
    pub fn home(tools: &'a mut dyn Tools) -> Result<Self, Problem> {
        let builds = Cache::home().map_err(Problem::Refused)?.dir().to_owned();
        Ok(Self::new(builds, tools))
    }

    /// `given` made ready for `device`: unpacked, found, unzipped and
    /// converted as it needs.
    pub fn open(&mut self, given: &Path, device: &Device) -> Result<Build, Problem> {
        let refuse = || Problem::Refused(format!("build {} isn't one {}", given.display(), device.takes()));
        let kind = Kind::of(given).ok_or_else(refuse)?;
        if (!kind.archive() && !device.kinds().contains(&kind)) || (kind == Kind::Dmg && *device != Device::Mac) {
            return Err(refuse());
        }
        if !given.exists() {
            return Err(Problem::Refused(format!("build {} isn't there: build the app first", given.display())));
        }
        let sha256 = crate::env::build::hash(given).map_err(Problem::Refused)?;
        let folder = self.builds.join(UNPACKED).join(&sha256);
        let (mut path, mut kind) = (given.to_owned(), kind);
        if kind.archive() {
            self.unpack(given, kind, &folder)?;
            path = found(given, &folder, device)?;
            kind = Kind::of(&path).expect("found by its kind");
        }
        let mut build = Build { given: given.to_owned(), sha256, path, kind, converted: false, notes: Vec::new() };
        match device {
            Device::Simulator(_) => self.for_simulator(&mut build, &folder)?,
            Device::Mac => build.path = self.executable(&build.path)?,
            Device::Android(_) | Device::Iphone(_) => {}
        }
        Ok(build)
    }

    /// Unpacks `archive` into `folder`, unless it's there from before.
    fn unpack(&mut self, archive: &Path, kind: Kind, folder: &Path) -> Result<(), Problem> {
        if folder.is_dir() {
            return Ok(());
        }
        let part = beside(folder, "part");
        let _ = std::fs::remove_dir_all(&part);
        std::fs::create_dir_all(&part).map_err(|error| making(&part, error))?;
        let unpacked = match kind {
            Kind::Zip => self.run("ditto", &["-x", "-k", &text(archive), &text(&part)]).map(drop),
            Kind::TarGz => self.run("tar", &["-xzf", &text(archive), "-C", &text(&part)]).map(drop),
            Kind::Dmg => self.copy_from_dmg(archive, &part),
            _ => unreachable!("only archives are unpacked"),
        };
        let done = unpacked.and_then(|()| std::fs::rename(&part, folder).map_err(|error| error.to_string()));
        if let Err(why) = done {
            let _ = std::fs::remove_dir_all(&part);
            return Err(Problem::Refused(format!("unpacking {}: {why}", archive.display())));
        }
        Ok(())
    }

    /// Copies the app on a disk image into `into`, the image attached
    /// read-only and out of sight, and detached after.
    fn copy_from_dmg(&mut self, dmg: &Path, into: &Path) -> Result<(), String> {
        let mount = beside(into, "mount");
        let _ = std::fs::create_dir_all(&mount);
        self.run(
            "hdiutil",
            &["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint", &text(&mount), &text(dmg)],
        )?;
        let copied = (|| {
            let apps = search(&mount, &[Kind::App], 2);
            let app = match apps.as_slice() {
                [app] => app,
                [] => return Err("it has no .app".to_owned()),
                many => return Err(format!("it has {} apps: {}", many.len(), names(many))),
            };
            let name = app.file_name().expect("found by its name");
            self.run("ditto", &[&text(app), &text(&into.join(name))]).map(drop)
        })();
        if self.run("hdiutil", &["detach", &text(&mount)]).is_err() {
            let _ = self.run("hdiutil", &["detach", "-force", &text(&mount)]);
        }
        let _ = std::fs::remove_dir(&mount);
        copied
    }

    /// Makes the build an app the simulator installs: an `.ipa` unzipped,
    /// and an app built for iPhone converted.
    fn for_simulator(&mut self, build: &mut Build, folder: &Path) -> Result<(), Problem> {
        let made = folder.join(MADE);
        if build.kind == Kind::Ipa {
            let unzipped = made.join("ipa");
            if !unzipped.is_dir() {
                let part = beside(&unzipped, "part");
                let _ = std::fs::remove_dir_all(&part);
                std::fs::create_dir_all(&part).map_err(|error| making(&part, error))?;
                self.run("ditto", &["-x", "-k", &text(&build.path), &text(&part)])
                    .and_then(|_| std::fs::rename(&part, &unzipped).map_err(|error| error.to_string()))
                    .map_err(|why| Problem::Refused(format!("unzipping {}: {why}", build.path.display())))?;
            }
            let apps = search(&unzipped.join("Payload"), &[Kind::App], 1);
            let [app] = apps.as_slice() else {
                return Err(Problem::Refused(format!("build {} has no Payload/*.app", build.given.display())));
            };
            build.path = app.clone();
            build.kind = Kind::App;
        }
        let app = build.path.clone();
        let platforms = self.platforms(&app);
        let simulator = platforms.is_empty() || platforms.iter().any(|platform| platform == "IOSSIMULATOR");
        if !simulator && platforms.iter().any(|platform| platform == "IOS") {
            build.path = self.convert(&app, &made.join("simulator"), &build.given)?;
            build.converted = true;
        } else if !simulator {
            return Err(Problem::Refused(format!(
                "build {} is built for {}, not for iPhone or the simulator",
                build.given.display(),
                platforms.join(" and ")
            )));
        }
        if !build.path.join("Frameworks/Flutter.framework").is_dir() {
            build.notes.push(format!(
                "{} isn't a Flutter app, so it has no slate server to connect to: the OS's touches still reach it",
                build.given.display()
            ));
        }
        Ok(())
    }

    /// The platforms `vtool` says the app's executable is built for:
    /// `IOS`, `IOSSIMULATOR`, `MACOS`. None when it can't tell.
    fn platforms(&mut self, app: &Path) -> Vec<String> {
        let Ok(executable) = self.bundle_executable(&app.join("Info.plist")) else {
            return Vec::new();
        };
        let shown = self.run("xcrun", &["vtool", "-show-build", &text(&app.join(executable))]).unwrap_or_default();
        let mut platforms: Vec<String> = shown
            .lines()
            .filter_map(|line| line.trim().strip_prefix("platform "))
            .map(|platform| platform.trim().to_owned())
            .collect();
        platforms.dedup();
        platforms
    }

    /// `app`, an iPhone build, converted for the simulator into `into`
    /// (once: a conversion there is used again).
    fn convert(&mut self, app: &Path, into: &Path, given: &Path) -> Result<PathBuf, Problem> {
        let converted = into.join(app.file_name().expect("an app has a name"));
        if converted.is_dir() {
            return Ok(converted);
        }
        let script = carried_tools(self.builds.parent().unwrap_or(&self.builds))
            .map_err(|why| Problem::Refused(format!("unpacking slate's ios-sim-release.sh: {why}")))?;
        let part = beside(into, "part");
        let _ = std::fs::remove_dir_all(&part);
        let done = self.run("bash", &[&text(&script), "--app", &text(app), "--out", &text(&part)]).and_then(|_| {
            if let Some(parent) = into.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::rename(&part, into).map_err(|error| error.to_string())
        });
        if let Err(why) = done {
            let _ = std::fs::remove_dir_all(&part);
            return Err(Problem::Refused(format!(
                "build {} is built for iPhone, and converting it for the simulator failed: {why}",
                given.display()
            )));
        }
        Ok(converted)
    }

    /// A Mac app's executable, `<app>/Contents/MacOS/<CFBundleExecutable>`.
    fn executable(&mut self, app: &Path) -> Result<PathBuf, Problem> {
        let name = self
            .bundle_executable(&app.join("Contents/Info.plist"))
            .map_err(|why| Problem::Refused(format!("{} isn't a Mac app: {why}", app.display())))?;
        let executable = app.join("Contents/MacOS").join(name);
        if !executable.is_file() {
            return Err(Problem::Refused(format!("{} has no executable {}", app.display(), executable.display())));
        }
        Ok(executable)
    }

    /// The `CFBundleExecutable` in an `Info.plist`.
    fn bundle_executable(&mut self, plist: &Path) -> Result<String, String> {
        let name = self.run("plutil", &["-extract", "CFBundleExecutable", "raw", "-o", "-", &text(plist)])?;
        let name = name.trim();
        if name.is_empty() || name.contains('/') {
            return Err(format!("{} names no CFBundleExecutable", plist.display()));
        }
        Ok(name.to_owned())
    }

    fn run(&mut self, program: &str, args: &[&str]) -> Result<String, String> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        self.tools.run(program, &args, &[])
    }

    // Installing.

    /// Installs `build` on `device` over the app, keeping its data. Gives
    /// the tool's own words when it fails.
    pub fn install(&mut self, build: &Build, device: &Device) -> Result<(), String> {
        let path = text(&build.path);
        match (device, build.kind) {
            (Device::Android(serial), Kind::Apk) => {
                // `-r` installs over the app, keeping its data; adb refuses
                // a build signed with another key or older than the
                // installed one rather than delete the app.
                let mut args = serial_args(serial);
                args.extend(["install".to_owned(), "-r".to_owned(), path]);
                self.tools.run("adb", &args, &[]).map(drop)
            }
            (Device::Android(serial), Kind::Apks) => self.install_apks(&build.path, serial),
            (Device::Android(serial), Kind::Aab) => {
                let apks = self.build_apks(build, serial)?;
                self.install_apks(&apks, serial)
            }
            (Device::Simulator(udid), Kind::App) => self.run("xcrun", &["simctl", "install", udid, &path]).map(drop),
            (Device::Iphone(udid), Kind::App | Kind::Ipa) => {
                self.run("xcrun", &["devicectl", "device", "install", "app", "--device", udid, &path]).map(drop)
            }
            (Device::Mac, _) => Ok(()),
            (device, kind) => unreachable!("{kind:?} isn't made for {device}"),
        }
    }

    /// The device's APKs from an app bundle, signed with the keystore
    /// `SLATE_KEYSTORE` names, or bundletool's debug keystore.
    fn build_apks(&mut self, build: &Build, serial: &Option<String>) -> Result<PathBuf, String> {
        let made = self.builds.join(UNPACKED).join(&build.sha256).join(MADE);
        std::fs::create_dir_all(&made).map_err(|error| format!("making {}: {error}", made.display()))?;
        let apks = made.join(format!("{}.apks", serial.as_deref().unwrap_or("device").replace(['/', ':'], "_")));
        let mut args = vec![
            "build-apks".to_owned(),
            format!("--bundle={}", build.path.display()),
            format!("--output={}", apks.display()),
            "--overwrite".to_owned(),
            "--connected-device".to_owned(),
        ];
        args.extend(device_args(serial));
        // Passwords go in files bundletool reads, so they're in no command
        // line and no error slate prints.
        let keys = tempfile::tempdir().map_err(|error| error.to_string())?;
        args.extend(keystore_args(&|name| std::env::var(name).ok(), keys.path())?);
        self.bundletool(&args)?;
        Ok(apks)
    }

    fn install_apks(&mut self, apks: &Path, serial: &Option<String>) -> Result<(), String> {
        let mut args = vec!["install-apks".to_owned(), format!("--apks={}", apks.display())];
        args.extend(device_args(serial));
        self.bundletool(&args)
    }

    /// Runs bundletool: `$SLATE_BUNDLETOOL`'s jar with java, or
    /// `bundletool` on the PATH. It's told where adb is.
    fn bundletool(&mut self, args: &[String]) -> Result<(), String> {
        let command = match &self.bundletool {
            Some(command) => command.clone(),
            None => match std::env::var_os("SLATE_BUNDLETOOL") {
                Some(jar) => vec!["java".to_owned(), "-jar".to_owned(), jar.to_string_lossy().into_owned()],
                None => vec![on_path("bundletool").map(|path| text(&path)).ok_or(
                    "an .aab or .apks installs with bundletool, and it isn't on the PATH: brew install bundletool, \
                     or set SLATE_BUNDLETOOL to its jar",
                )?],
            },
        };
        let (program, before) = command.split_first().expect("a command");
        let mut all = before.to_vec();
        all.extend(args.iter().cloned());
        if self.bundletool.is_none()
            && let Some(adb) = on_path("adb")
        {
            all.push(format!("--adb={}", adb.display()));
        }
        self.tools.run(program, &all, &[]).map(drop)
    }
}

/// `--device-id=<serial>`, or nothing for the only device.
fn device_args(serial: &Option<String>) -> Vec<String> {
    serial.iter().map(|serial| format!("--device-id={serial}")).collect()
}

/// `-s <serial>`, or nothing for the only device.
fn serial_args(serial: &Option<String>) -> Vec<String> {
    serial.iter().flat_map(|serial| ["-s".to_owned(), serial.clone()]).collect()
}

/// bundletool's keystore flags from `SLATE_KEYSTORE`, `SLATE_KEYSTORE_PASS`,
/// `SLATE_KEY_ALIAS` and `SLATE_KEY_PASS`, each password written to a file
/// in `dir`. None without `SLATE_KEYSTORE`: bundletool signs with
/// `~/.android/debug.keystore`.
pub fn keystore_args(var: &dyn Fn(&str) -> Option<String>, dir: &Path) -> Result<Vec<String>, String> {
    let Some(keystore) = var("SLATE_KEYSTORE").filter(|keystore| !keystore.is_empty()) else {
        return Ok(Vec::new());
    };
    let alias = var("SLATE_KEY_ALIAS")
        .filter(|alias| !alias.is_empty())
        .ok_or("SLATE_KEYSTORE needs SLATE_KEY_ALIAS, the key's alias in it")?;
    let mut args = vec![format!("--ks={keystore}"), format!("--ks-key-alias={alias}")];
    let password = |name: &str, flag: &str, args: &mut Vec<String>| -> Result<(), String> {
        if let Some(password) = var(name) {
            let file = dir.join(name);
            std::fs::write(&file, password).map_err(|error| format!("writing {name}: {error}"))?;
            args.push(format!("--{flag}=file:{}", file.display()));
        }
        Ok(())
    };
    password("SLATE_KEYSTORE_PASS", "ks-pass", &mut args)?;
    password("SLATE_KEY_PASS", "key-pass", &mut args)?;
    Ok(args)
}

/// The one build `device` takes in the unpacked `folder` of `given`.
fn found(given: &Path, folder: &Path, device: &Device) -> Result<PathBuf, Problem> {
    let builds = search(folder, device.kinds(), 4);
    let shallowest = builds.iter().map(|path| path.components().count()).min();
    let top: Vec<PathBuf> =
        builds.iter().filter(|path| Some(path.components().count()) == shallowest).cloned().collect();
    match top.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(Problem::Refused(format!("build {} has no {} in it", given.display(), device.wants()))),
        many => Err(Problem::Refused(format!(
            "build {} has {} builds in it ({}): give the one to install",
            given.display(),
            many.len(),
            names(many)
        ))),
    }
}

/// The builds of `kinds` under `dir`, `depth` folders down at most: not
/// inside a build, a hidden folder or `__MACOSX`, and not through a link.
fn search(dir: &Path, kinds: &[Kind], depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else { continue };
        if name.starts_with('.') || name == "__MACOSX" || kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        match Kind::of(&path) {
            Some(Kind::App) if kind.is_dir() && kinds.contains(&Kind::App) => found.push(path),
            Some(Kind::App) => {}
            Some(build) if kind.is_file() && kinds.contains(&build) => found.push(path),
            _ if kind.is_dir() && depth > 0 && !name.ends_with(".framework") => {
                found.extend(search(&path, kinds, depth - 1));
            }
            _ => {}
        }
    }
    found
}

fn names(paths: &[PathBuf]) -> String {
    paths.iter().map(|path| path.file_name().unwrap_or_default().to_string_lossy()).collect::<Vec<_>>().join(", ")
}

/// A folder beside `path` for work on it: `<path>.<what>-<pid>`.
fn beside(path: &Path, what: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{name}.{what}-{}", std::process::id()))
}

fn making(path: &Path, error: std::io::Error) -> Problem {
    Problem::Refused(format!("making {}: {error}", path.display()))
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `program` found on the PATH.
fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(program)).find(|path| path.is_file())
}

/// The scripts that convert an iPhone build for the simulator, carried in
/// the binary.
const CARRIED: [(&str, &str); 5] = [
    ("ios-sim-release.sh", include_str!("../../../scripts/ios-sim-release.sh")),
    ("ios-sim-release/add_dylib.py", include_str!("../../../scripts/ios-sim-release/add_dylib.py")),
    ("ios-sim-release/add_entitlements.py", include_str!("../../../scripts/ios-sim-release/add_entitlements.py")),
    ("ios-sim-release/metallibs.py", include_str!("../../../scripts/ios-sim-release/metallibs.py")),
    ("ios-sim-release/sim_metal.m", include_str!("../../../scripts/ios-sim-release/sim_metal.m")),
];

/// Writes the carried scripts into `<home>/tools/<version>/` where they
/// aren't there as carried, and gives `ios-sim-release.sh`'s path.
pub fn carried_tools(home: &Path) -> Result<PathBuf, String> {
    let dir = home.join("tools").join(env!("CARGO_PKG_VERSION"));
    for (name, content) in CARRIED {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).is_ok_and(|there| there == content) {
            continue;
        }
        std::fs::create_dir_all(path.parent().expect("in the tools folder"))
            .map_err(|error| format!("making {}: {error}", dir.display()))?;
        let part = beside(&path, "part");
        std::fs::write(&part, content)
            .and_then(|()| std::fs::rename(&part, &path))
            .map_err(|error| format!("writing {}: {error}", path.display()))?;
    }
    Ok(dir.join(CARRIED[0].0))
}

/// `slate install`'s arguments.
#[derive(Debug, clap::Args)]
#[command(group(clap::ArgGroup::new("onto").required(true).args(["to", "device", "mac"])))]
pub struct InstallArgs {
    /// The build: an .apk, .aab, .apks, .app, .ipa, .zip, .tar.gz or .dmg, a path or an https URL.
    pub build: String,
    /// The connection whose device gets it, from slate connect --as.
    #[arg(long, value_name = "NAME")]
    pub to: Option<String>,
    /// The device that gets it: an adb serial, or a booted simulator's or a connected iPhone's udid.
    #[arg(long, value_name = "UDID|SERIAL")]
    pub device: Option<String>,
    /// Unpack a Mac app and print the executable to launch; nothing is copied into /Applications.
    #[arg(long)]
    pub mac: bool,
    /// The build's SHA-256, in hex: it must match.
    #[arg(long, value_name = "HEX")]
    pub sha256: Option<String>,
}

/// `slate install`: the build made ready and installed over the app on the
/// device, keeping its data; on the Mac, the executable printed.
pub fn command(args: &InstallArgs) -> Result<(), Problem> {
    let mut tools = crate::connect::System;
    let given = if crate::builds::is_url(&args.build) {
        let fetched = Cache::home().map_err(Problem::Refused)?.fetch(&args.build, args.sha256.as_deref())?;
        if let Some(warning) = &fetched.warning {
            eprintln!("slate: warning: {warning}");
        }
        fetched.path
    } else {
        crate::config::absolute(Path::new(&args.build))
    };
    let device = match (&args.to, &args.device) {
        (Some(name), _) => {
            let dir = crate::connect::connections_dir().map_err(Problem::Refused)?;
            Device::of(&crate::connect::Connection::load(&dir, name).map_err(Problem::Unreachable)?.link)
        }
        (None, Some(device)) => find_device(device, &mut tools)?,
        (None, None) => Device::Mac,
    };
    let mut maker = Maker::home(&mut tools)?;
    let build = maker.open(&given, &device)?;
    if let Some(pin) = &args.sha256
        && !crate::builds::is_url(&args.build)
        && !pin.eq_ignore_ascii_case(&build.sha256)
    {
        return Err(Problem::Refused(format!("build {} has SHA-256 {}, not {pin}", given.display(), build.sha256)));
    }
    if build.converted {
        eprintln!("slate: converted {} for the simulator: {}", given.display(), build.path.display());
    }
    maker.install(&build, &device).map_err(|why| refused_install(&build, &device, &why))?;
    for note in &build.notes {
        eprintln!("slate: note: {note}");
    }
    match device {
        Device::Mac => println!("{}", build.path.display()),
        device if build.path == given => println!("installed {} on {device}", given.display()),
        device => println!("installed {} on {device}, from {}", build.path.display(), given.display()),
    }
    Ok(())
}

/// Why an install failed, naming the build, and a converted one as such.
pub fn refused_install(build: &Build, device: &Device, why: &str) -> Problem {
    if build.converted {
        Problem::Refused(format!(
            "build {} is built for iPhone; converted for the simulator ({}), {device} won't install it: {why}",
            build.given.display(),
            build.path.display()
        ))
    } else {
        Problem::Refused(format!("installing {} on {device}: {why}", build.given.display()))
    }
}

/// The device `name` is: an adb serial, a simulator's udid or name, or an
/// iPhone's udid.
fn find_device(name: &str, tools: &mut dyn Tools) -> Result<Device, Problem> {
    let run = |tools: &mut dyn Tools, program: &str, args: &[&str]| {
        tools.run(program, &args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(), &[])
    };
    if let Ok(listed) = run(tools, "adb", &["devices"])
        && listed.lines().skip(1).any(|line| line.split_whitespace().next() == Some(name))
    {
        return Ok(Device::Android(Some(name.to_owned())));
    }
    if let Ok(listed) = run(tools, "xcrun", &["simctl", "list", "devices", "-j"]) {
        match crate::env::build::booted_simulator(&listed, name) {
            Ok((udid, _)) => return Ok(Device::Simulator(udid)),
            Err(crate::env::build::Stop::Refused(why)) => return Err(Problem::Refused(why)),
            Err(crate::env::build::Stop::Unreachable(why)) if !why.starts_with("simctl has no simulator") => {
                return Err(Problem::Unreachable(why));
            }
            Err(_) => {}
        }
    }
    if let Ok(listed) = run(tools, "xcrun", &["devicectl", "list", "devices", "-q", "--json-output", "-"]) {
        match crate::env::build::connected_iphone(&listed, name) {
            Ok(_) => return Ok(Device::Iphone(name.to_owned())),
            Err(crate::env::build::Stop::Unreachable(why)) if !why.starts_with("devicectl has no iPhone") => {
                return Err(Problem::Unreachable(why));
            }
            Err(_) => {}
        }
    }
    Err(Problem::Unreachable(format!(
        "no device {name}: not an adb serial, a simulator's udid or name, or a connected iPhone's udid"
    )))
}

/// A Mac `[app] path` or `slate connect --mac` program: an `.app`, or an
/// archive of one, is its executable; anything else is itself.
pub fn mac_program(program: &str) -> Result<String, Problem> {
    let path = Path::new(program);
    if Kind::of(path).is_none_or(|kind| !matches!(kind, Kind::App | Kind::Zip | Kind::TarGz | Kind::Dmg)) {
        return Ok(program.to_owned());
    }
    let mut tools = crate::connect::System;
    let build = Maker::home(&mut tools)?.open(path, &Device::Mac)?;
    Ok(text(&build.path))
}

#[cfg(test)]
mod tests;
