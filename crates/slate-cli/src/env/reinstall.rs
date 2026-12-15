//! Reinstalling the app when nothing cheaper reaches what the environment
//! wants (`docs/environments.md#reinstalling`): a permission only a fresh
//! install takes back to `not-asked`, or a `fresh-install` the env provides
//! and the record has none of left.
//!
//! It deletes the user's app and its data, so it happens only with
//! `reinstall = "if-needed"`, only on a device that can install the app
//! again, and only once per setup: never when the record and the device
//! already match, and never for a state a reset or the app's own request
//! reaches. With no `build`, the installed app is copied out next to the
//! record before anything is deleted, and kept there when installing it
//! again fails.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::json;
use slate::wire::{ENV_PORT, ENV_TOKEN};

use super::permissions::{Command, Route, Setup, plan};
use super::{Device, Environment, FRESH_INSTALL, Fresh, FreshInstall, Permission, Record, Reinstall};
use crate::connect::Link;
use crate::report::Exit;

/// How long the app has to serve again after the reinstall launches it.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Why `env`'s device can't reinstall the app, `None` when it can.
pub fn cannot(env: &Environment) -> Option<String> {
    match env.device.value {
        Device::Mac => Some("the Mac installs nothing to reinstall".into()),
        // A real iPhone gives no copy of an installed app back.
        Device::Ios(_) if env.build.is_none() => Some("a reinstall on a real iPhone needs build".into()),
        _ => None,
    }
}

/// Whether `env` may reinstall at all.
fn may(env: &Environment) -> bool {
    env.reinstall.value == Reinstall::IfNeeded && cannot(env).is_none()
}

/// Why `env` wants a fresh install `record` hasn't got, `None` when it
/// wants none or has an unused one.
fn fresh_wanted(env: &Environment, record: &Record) -> Option<String> {
    if !env.provides.value.iter().any(|need| need == FRESH_INSTALL) {
        return None;
    }
    match record.fresh() {
        Fresh::Unused => None,
        Fresh::None => Some(format!("{FRESH_INSTALL}: setup hasn't made one")),
        Fresh::UsedBy(test) => Some(format!("{FRESH_INSTALL}: {test} used the last one")),
    }
}

/// Why setup reinstalls, from the record and the routes it planned: each
/// permission only a reinstall reaches, and a `fresh-install` the record has
/// none of left. `None` when it doesn't.
pub fn reason(env: &Environment, record: &Record, routes: &BTreeMap<Permission, Route>) -> Option<String> {
    if !may(env) {
        return None;
    }
    let mut why: Vec<String> = routes
        .iter()
        .filter_map(|(permission, route)| match route {
            Route::Reinstall(why) => Some(format!("{permission} wanted {}: {why}", env.permissions.value[permission])),
            _ => None,
        })
        .collect();
    why.extend(fresh_wanted(env, record));
    (!why.is_empty()).then(|| why.join("; "))
}

/// Where a copy of the app is kept while it's reinstalled: beside the
/// record at `record`.
pub fn keep_dir(record: &Path) -> PathBuf {
    record.with_extension("reinstall")
}

/// Sets the permissions up as [`Setup::up`] does, reinstalling first when
/// [`reason`] gives one, and gives the record. When the build step
/// `installed` the env's build, which stops the app, the app is launched
/// again before anything is read. Nothing else is done when nothing
/// was `installed`, the record already agrees with the env, any fresh
/// install it wants is still unused, and the device reads as the record
/// says.
pub fn permissions(
    setup: &mut Setup<'_>,
    record: Record,
    installed: bool,
    link: &Link,
    keep: &Path,
) -> Result<Record, Exit> {
    let env = setup.env;
    if installed {
        // Installing the build over the app stops it.
        setup.launch()?;
    }
    if !installed
        && record.differences(env, &env.device.value).is_empty()
        && fresh_wanted(env, &record).is_none()
        && setup.unchanged(&record)?
    {
        return Ok(record);
    }
    if !may(env) {
        return setup.up(record);
    }
    let read = setup.read()?;
    let routes = plan(&setup.target, &env.permissions.value, &read);
    let Some(reason) = reason(env, &record, &routes) else {
        return setup.up(record);
    };
    eprintln!("slate: env {}: reinstalling {} on {}: {reason}", env.name, env.app.value, env.device.value);
    reinstall(setup, link, keep)?;
    let mut record = Record {
        fresh_install: Some(FreshInstall {
            installed: crate::report::utc(SystemTime::now()),
            reason: Some(reason),
            used_by: None,
        }),
        keychain: matches!(link, Link::Simulator { .. } | Link::Ios { .. }).then(|| "kept".to_owned()),
        ..record
    };
    record = setup.up(record)?;
    // Every permission went back to not-asked: what setup did after says so.
    for (permission, applied) in &mut record.permissions {
        let before = routes.get(permission);
        applied.how = match applied.how.as_str() {
            "already" if before == Some(&Route::Already) => continue,
            "already" => "reinstall".into(),
            how => format!("reinstall, {how}"),
        };
    }
    Ok(record)
}

/// Deletes the app and installs it again: the env's build, or a copy of the
/// installed app taken into `keep` first. Then Android's data is cleared,
/// since installing again can restore it from a backup, and the app is
/// launched with the connection's token.
fn reinstall(setup: &mut Setup<'_>, link: &Link, keep: &Path) -> Result<(), Exit> {
    let env = setup.env;
    if let Some(cannot) = cannot(env) {
        return Err(Exit::config(format!("env {}: {cannot}", env.name)));
    }
    let device_port = device_port(link, "a reinstall")?;
    let files = match &env.build {
        Some(build) => vec![build.value.clone()],
        None => copy_out(setup, link, keep).map_err(|why| {
            Exit::connect(format!(
                "copying {} out before reinstalling it, so nothing was deleted: {why}",
                env.app.value
            ))
        })?,
    };
    let (delete, install) = commands(link, &files);
    setup.stop();
    for (program, args) in delete {
        setup
            .tools
            .run(program, &args, &[])
            .map_err(|why| Exit::connect(format!("uninstalling {}: {why}", env.app.value)))?;
    }
    for (program, args) in install {
        setup.tools.run(program, &args, &[]).map_err(|why| {
            let copy =
                if env.build.is_none() { format!(". The copy is kept in {}", keep.display()) } else { String::new() };
            Exit::connect(format!("{} was uninstalled, and installing it again failed: {why}{copy}", env.app.value))
        })?;
    }
    if env.build.is_none() {
        let _ = std::fs::remove_dir_all(keep);
    }
    launch(setup, link, device_port)
}

/// The port the app serves on in the phone, which a launch gives it: 0
/// on any other device. A connection saved before Slate kept it is refused,
/// since setup can't launch the app again after `after`.
pub(super) fn device_port(link: &Link, after: &str) -> Result<u16, Exit> {
    match link {
        Link::Ios { device_port: None, .. } => Err(Exit::connect(format!(
            "the connection doesn't say which port the app serves on the phone, so setup can't launch it \
             again after {after}: slate connect again"
        ))),
        Link::Ios { device_port: Some(port), .. } => Ok(*port),
        _ => Ok(0),
    }
}

/// The commands that delete the app on `link`'s device and install `files`:
/// the app, or on Android its APKs.
pub fn commands(link: &Link, files: &[PathBuf]) -> (Vec<Command>, Vec<Command>) {
    let files: Vec<String> = files.iter().map(|file| file.display().to_string()).collect();
    match link {
        Link::Android { serial, package, .. } => {
            let install = if files.len() == 1 { "install" } else { "install-multiple" };
            let mut install = adb(serial, &[install]);
            install.extend(files);
            (
                vec![("adb", adb(serial, &["uninstall", package]))],
                vec![("adb", install), ("adb", adb(serial, &["shell", "pm", "clear", package]))],
            )
        }
        Link::Simulator { device, bundle, .. } => (
            vec![("xcrun", strings(&["simctl", "uninstall", device, bundle]))],
            files.iter().map(|app| ("xcrun", strings(&["simctl", "install", device, app]))).collect(),
        ),
        Link::Ios { udid, bundle, .. } => {
            let device = ["devicectl", "device"];
            let uninstall = [&device[..], &["uninstall", "app", "--device", udid, bundle]].concat();
            (
                vec![("xcrun", strings(&uninstall))],
                files
                    .iter()
                    .map(|app| ("xcrun", strings(&[&device[..], &["install", "app", "--device", udid, app]].concat())))
                    .collect(),
            )
        }
        Link::Mac { .. } => (Vec::new(), Vec::new()),
    }
}

/// Copies the installed app into `keep` (emptied first) and gives the
/// files to install: Android's APKs from `pm path`, or the simulator's
/// `.app` from its container. Each is checked there before anything is
/// deleted.
fn copy_out(setup: &mut Setup<'_>, link: &Link, keep: &Path) -> Result<Vec<PathBuf>, String> {
    let _ = std::fs::remove_dir_all(keep);
    std::fs::create_dir_all(keep).map_err(|error| format!("making {}: {error}", keep.display()))?;
    let mut copies = Vec::new();
    match link {
        Link::Android { serial, package, .. } => {
            let paths = setup.tools.run("adb", &adb(serial, &["shell", "pm", "path", package]), &[])?;
            for remote in paths.lines().filter_map(|line| line.trim().strip_prefix("package:")) {
                let name = Path::new(remote).file_name().ok_or_else(|| format!("pm path gave {remote:?}"))?;
                let copy = keep.join(name);
                setup.tools.run("adb", &adb(serial, &["pull", remote, &copy.display().to_string()]), &[])?;
                copies.push(copy);
            }
            if copies.is_empty() {
                return Err(format!("pm path found no APK for {package}: {}", paths.trim()));
            }
        }
        Link::Simulator { device, bundle, .. } => {
            let said =
                setup.tools.run("xcrun", &strings(&["simctl", "get_app_container", device, bundle, "app"]), &[])?;
            let app = PathBuf::from(said.trim());
            let name = app.file_name().ok_or_else(|| format!("simctl get_app_container gave {:?}", said.trim()))?;
            let copy = keep.join(name);
            setup.tools.run("ditto", &[app.display().to_string(), copy.display().to_string()], &[])?;
            copies.push(copy);
        }
        Link::Ios { .. } | Link::Mac { .. } => unreachable!("cannot() refuses these without a build"),
    }
    for copy in &copies {
        let there = std::fs::metadata(copy).is_ok_and(|meta| meta.is_dir() || meta.len() > 0);
        if !there {
            return Err(format!("{} isn't there after copying it", copy.display()));
        }
    }
    Ok(copies)
}

/// Launches the app after a reinstall or an install over it, either of
/// which stops it, and waits for its server.
pub(super) fn launch(setup: &mut Setup<'_>, link: &Link, device_port: u16) -> Result<(), Exit> {
    let Link::Ios { udid, bundle, .. } = link else {
        return setup.launch();
    };
    let env = json!({ ENV_TOKEN: setup.token, ENV_PORT: device_port.to_string() }).to_string();
    let args = strings(&[
        "devicectl",
        "device",
        "process",
        "launch",
        "--device",
        udid,
        "--terminate-existing",
        "-e",
        &env,
        bundle,
    ]);
    setup.tools.run("xcrun", &args, &[]).map_err(|why| Exit::connect(format!("launching {bundle}: {why}")))?;
    crate::connect::wait_for_info(setup.client, LAUNCH_TIMEOUT)
        .map(|_| ())
        .map_err(|why| Exit::connect(format!("after setup installed the app: {why}")))
}

fn adb(serial: &Option<String>, args: &[&str]) -> Vec<String> {
    let mut all = Vec::new();
    if let Some(serial) = serial {
        all.extend(["-s".to_owned(), serial.clone()]);
    }
    all.extend(strings(args));
    all
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

#[cfg(test)]
#[path = "reinstall_tests.rs"]
mod tests;
