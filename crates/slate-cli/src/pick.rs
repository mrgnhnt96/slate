//! `slate pick -- <app>`: launch a GPUI app shown, with Slate's overlay
//! naming the node under the pointer (`SLATE_PICK=1`; the app's side is
//! `slate`'s `pick` module). It's connected as `slate connect` would, so
//! `slate tree`, `act` and `shot` reach it while it runs, and the
//! connection goes when the app quits.

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

use slate::Size;
use slate::protocol::{ENV_PICK, ENV_SIZE};
use slate::wire::{ENV_PORT, ENV_TOKEN};

use crate::connect::{self, Connection, Link};

#[derive(Debug, clap::Args)]
pub struct PickArgs {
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
    #[arg(last = true, value_name = "APP", required = true)]
    pub app: Vec<String>,
}

/// The app's environment: the server's token and port, and pick mode.
fn env(token: &str, port: u16, size: Option<Size>) -> Vec<(String, String)> {
    let mut env = vec![
        (ENV_TOKEN.to_owned(), token.to_owned()),
        (ENV_PORT.to_owned(), port.to_string()),
        (ENV_PICK.to_owned(), "1".to_owned()),
    ];
    if let Some(size) = size {
        env.push((ENV_SIZE.to_owned(), size.to_string()));
    }
    env
}

/// `slate pick`: runs until the app quits.
pub fn run(args: &PickArgs) -> Result<(), String> {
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
        .envs(env(&token, port, args.size))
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
        Ok(_) => println!(
            "picking in {}: point at a control to see its selector, click to copy it, option-click to use the \
             app. slate tree, act and shot reach it as {:?}. Quit the app to stop.",
            connection.app, args.name
        ),
        Err(problem) => eprintln!("slate: couldn't save the connection: {problem}"),
    }
    let status = child.wait().map_err(|error| format!("waiting for the app: {error}"));
    // The connection goes with the app, unless another took its name since.
    if saved.is_ok() && Connection::load(&dir, &args.name).is_ok_and(|now| now.token == connection.token) {
        let _ = std::fs::remove_file(dir.join(format!("{}.json", args.name)));
    }
    let status = status?;
    if status.success() { Ok(()) } else { Err(format!("the app quit with {status}")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_serves_and_picks() {
        let env = env("t0k3n", 7600, Some(Size { width: 800., height: 600. }));
        let names: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, [ENV_TOKEN, ENV_PORT, ENV_PICK, ENV_SIZE]);
        assert_eq!(env[2].1, "1");
        assert_eq!(env[1].1, "7600");
        assert!(!names.contains(&slate::protocol::ENV_ENABLED), "pick runs the app shown");
    }
}
