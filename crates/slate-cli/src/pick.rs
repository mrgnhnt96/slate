//! `slate pick -- <app>`: launch a GPUI app shown, with Slate's overlay
//! naming the node under the pointer (`SLATE_PICK=1`; the app's side is
//! `slate`'s `pick` module). It's connected as `slate connect` would, so
//! `slate tree`, `act` and `shot` reach it while it runs, and the
//! connection goes when the app quits.
//!
//! `slate pick --to <connection>`: pick in an app that's connected already,
//! such as a Flutter app on a simulator, which draws the overlay itself
//! (the `overlay` module).

use std::collections::BTreeMap;
use std::process::{Command, ExitStatus};
use std::time::Duration;

use slate::Size;
use slate::protocol::{ENV_PICK, ENV_SIZE};
use slate::wire::{ENV_PORT, ENV_TOKEN};

use crate::connect::{self, Connection, Link};
use crate::overlay::{self, Mode};

#[derive(Debug, clap::Args)]
pub struct PickArgs {
    /// Pick in an app connected already (slate connect --as NAME), such as
    /// a Flutter app on a phone, in place of launching one.
    #[arg(long, value_name = "NAME", conflicts_with_all = ["app", "size", "name"])]
    pub to: Option<String>,
    /// The connection's name, for slate tree, act and shot --to.
    #[arg(long = "as", value_name = "NAME", default_value = connect::DEFAULT_NAME)]
    pub name: String,
    /// The window size in points, WIDTHxHEIGHT. The app's own size when left out.
    #[arg(long, value_parser = Size::parse)]
    pub size: Option<Size>,
    /// Milliseconds to wait for the app's server to answer.
    #[arg(long, default_value_t = 30_000)]
    pub timeout: u64,
    /// The app and its arguments, after `--`. It must call the slate crate
    /// and serve: a debug build, or a release build given SLATE_TOKEN.
    #[arg(last = true, value_name = "APP", required_unless_present = "to")]
    pub app: Vec<String>,
}

/// The app's environment: the server's token and port, and the mode it
/// runs shown in (`SLATE_PICK` or `SLATE_RECORD`).
fn env(token: &str, port: u16, size: Option<Size>, mode: (&str, &str)) -> Vec<(String, String)> {
    let mut env = vec![
        (ENV_TOKEN.to_owned(), token.to_owned()),
        (ENV_PORT.to_owned(), port.to_string()),
        (mode.0.to_owned(), mode.1.to_owned()),
    ];
    if let Some(size) = size {
        env.push((ENV_SIZE.to_owned(), size.to_string()));
    }
    env
}

/// `slate pick`: runs until the app quits.
pub fn run(args: &PickArgs) -> Result<(), String> {
    if let Some(to) = &args.to {
        return on_connection(to);
    }
    let status = shown(
        args,
        (ENV_PICK, "1"),
        |app| {
            format!(
                "picking in {app}: point at a control to see its selector, click to copy it, option-click to use the \
                 app. slate tree, act and shot reach it as {:?}. Quit the app to stop.",
                args.name
            )
        },
        || {},
    )?;
    if status.success() { Ok(()) } else { Err(format!("the app quit with {status}")) }
}

/// `slate pick --to`: until Done in the app's overlay, or Enter here.
fn on_connection(to: &str) -> Result<(), String> {
    let client = connection(to)?;
    println!(
        "picking in {to}: touch a control to see its selector, lift to copy it; Use app lets touches through. Done in \
         the app, or Enter here, stops."
    );
    overlay::watch(
        &client,
        Mode::Pick,
        |selector| {
            println!("{selector}");
            if let Err(problem) = copy(selector) {
                eprintln!("slate: couldn't copy {selector}: {problem}");
            }
        },
        |_| Ok(()),
    )?;
    Ok(())
}

/// The client for the saved connection `name`.
pub fn connection(name: &str) -> Result<crate::client::Client, String> {
    Ok(Connection::load(&connect::connections_dir()?, name)?.client())
}

/// Puts `text` on the Mac's clipboard.
fn copy(text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut child = Command::new("pbcopy")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("running pbcopy: {error}"))?;
    child.stdin.take().ok_or("pbcopy took no input")?.write_all(text.as_bytes()).map_err(|error| error.to_string())?;
    let status = child.wait().map_err(|error| error.to_string())?;
    if status.success() { Ok(()) } else { Err(format!("pbcopy quit with {status}")) }
}

/// Launches the app shown in `mode`, connected as `slate connect` would,
/// says `about` once its server answers, and calls `tick` about every 200 ms
/// until it quits, and once more after. The connection goes with the app.
pub fn shown(
    args: &PickArgs,
    mode: (&str, &str),
    about: impl FnOnce(&str) -> String,
    mut tick: impl FnMut(),
) -> Result<ExitStatus, String> {
    let dir = connect::connections_dir()?;
    if let Ok(old) = Connection::load(&dir, &args.name) {
        for problem in connect::unlink(&old, false, &mut connect::System) {
            eprintln!("slate: dropping the old {:?} connection: {problem}", args.name);
        }
    }
    let token = connect::new_token()?;
    let port = connect::free_port()?;
    let (program, rest) = args.app.split_first().ok_or("no app to launch: give it after --")?;
    let mut child = Command::new(program)
        .args(rest)
        .envs(env(&token, port, args.size, mode))
        .spawn()
        .map_err(|error| format!("launching {program}: {error}"))?;
    let mut connection = Connection {
        port,
        token,
        link: Link::Mac { app_pid: Some(child.id()) },
        app: String::new(),
        look: BTreeMap::new(),
    };
    let info = match connect::wait_for_info(&connection.client(), Duration::from_millis(args.timeout)) {
        Ok(info) => info,
        Err(problem) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(problem);
        }
    };
    connection.app = info.describe();
    let saved = connection.save(&dir, &args.name);
    match &saved {
        Ok(_) => println!("{}", about(&connection.app)),
        Err(problem) => eprintln!("slate: couldn't save the connection: {problem}"),
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => tick(),
            Err(error) => break Err(format!("waiting for the app: {error}")),
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    tick();
    // The connection goes with the app, unless another took its name since.
    if saved.is_ok() && Connection::load(&dir, &args.name).is_ok_and(|now| now.token == connection.token) {
        let _ = std::fs::remove_file(dir.join(format!("{}.json", args.name)));
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_serves_and_picks() {
        let env = env("t0k3n", 7600, Some(Size { width: 800., height: 600. }), (ENV_PICK, "1"));
        let names: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, [ENV_TOKEN, ENV_PORT, ENV_PICK, ENV_SIZE]);
        assert_eq!(env[2].1, "1");
        assert_eq!(env[1].1, "7600");
        assert!(!names.contains(&slate::protocol::ENV_ENABLED), "pick runs the app shown");
    }
}
