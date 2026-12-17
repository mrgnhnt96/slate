//! `slate connect` and `slate disconnect`: launch an app with a token (or
//! take the one a debug build printed), carry a Mac port to its server, wait
//! for `GET /info` and save the connection under a name, so `slate tree`,
//! `act`, `shot` and `drive --to` can reach it. `docs/protocol.md` has the
//! launch commands this runs.

use std::collections::BTreeMap;
use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use slate::look::{Key, Look};
use slate::protocol::{ENV_ENABLED, ENV_SIZE};
use slate::wire::{ENV_PORT, ENV_TOKEN, FIRST_PORT, Info, LAST_PORT, PROTOCOL, android_socket, token_is_valid};

use crate::ConnectArgs;
use crate::client::{Client, Failure};

/// The connection `slate tree`, `act`, `shot` and `drive --to` use when they
/// don't name one.
pub const DEFAULT_NAME: &str = "app";

/// A saved connection: where the server answers, its token, and what to
/// undo when it's dropped.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    /// The Mac port that reaches the server.
    pub port: u16,
    pub token: String,
    pub link: Link,
    /// The app, as `GET /info` described it.
    pub app: String,
    /// The time and look it was launched with, as the launch values, so a
    /// relaunch gives it them again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub look: BTreeMap<String, String>,
}

/// How the Mac reaches the app, and whether `slate connect` launched it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Link {
    /// `adb forward tcp:<port> localabstract:slate_<package>`.
    Android { serial: Option<String>, package: String, launched: bool },
    /// `iproxy <port>:<device port> -u <udid>`, running as `iproxy_pid`.
    /// `device_port` is the app's port on the phone, which a relaunch gives
    /// it again; connections saved before it was kept have none.
    Ios {
        udid: String,
        bundle: String,
        iproxy_pid: u32,
        app_pid: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_port: Option<u16>,
    },
    /// A simulator shares the Mac's loopback.
    Simulator { device: String, bundle: String, launched: bool },
    /// A Mac app, `app_pid` when `slate connect` launched it.
    Mac { app_pid: Option<u32> },
}

impl Connection {
    /// The client for the app, with the OS's touches on an Android device
    /// (adb), an iOS simulator (idb) or a real iPhone (CoreDevice's HID
    /// service).
    pub fn client(&self) -> Client {
        use crate::procs::Tracked;
        use crate::touch::{Android, Iphone, Simulator};
        use std::sync::Arc;
        let client = Client::new(self.port, &self.token);
        match &self.link {
            Link::Android { serial, .. } => {
                client.with_touch(Arc::new(Android::new(serial.clone(), Box::new(Tracked::default()))))
            }
            Link::Simulator { device, .. } => {
                client.with_touch(Arc::new(Simulator::new(device.clone(), Box::new(Tracked::default()))))
            }
            Link::Ios { udid, .. } => {
                client.with_touch(Arc::new(Iphone::new(udid.clone(), Box::new(Tracked::default()))))
            }
            Link::Mac { .. } => client,
        }
    }
}

/// Runs the tools a connection needs (`adb`, `xcrun`, `iproxy`), so tests
/// can stand in for them.
pub trait Tools {
    /// Runs a tool to the end and gives its output, or why it failed.
    fn run(&mut self, program: &str, args: &[String], env: &[(String, String)]) -> Result<String, String>;
    /// Starts a tool that keeps running after `slate` exits, its output going
    /// to `log`, and gives its process id.
    fn start(&mut self, program: &str, args: &[String], env: &[(String, String)], log: &Path) -> Result<u32, String>;
    /// Stops a process `start` started.
    fn stop(&mut self, pid: u32);
}

/// The real tools.
pub struct System;

impl Tools for System {
    fn run(&mut self, program: &str, args: &[String], env: &[(String, String)]) -> Result<String, String> {
        let output = Command::new(program)
            .args(args)
            .envs(env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("running {program}: {error}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("{program} {} failed ({}): {}", args.join(" "), output.status, stderr.trim()));
        }
        Ok(stdout)
    }

    fn start(&mut self, program: &str, args: &[String], env: &[(String, String)], log: &Path) -> Result<u32, String> {
        use std::os::unix::process::CommandExt;
        let out = std::fs::File::create(log).map_err(|error| format!("making {}: {error}", log.display()))?;
        let err = out.try_clone().map_err(|error| error.to_string())?;
        let mut command = Command::new(program);
        for key in Key::ALL {
            command.env_remove(key.env());
        }
        let child = command
            .args(args)
            .envs(env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            // Its own process group, so a Ctrl-C in the terminal that ran
            // `slate connect` doesn't stop it.
            .process_group(0)
            .spawn()
            .map_err(|error| format!("launching {program}: {error}"))?;
        Ok(child.id())
    }

    fn stop(&mut self, pid: u32) {
        let _ = Command::new("kill").arg("-TERM").arg(pid.to_string()).status();
    }
}

/// Where connections are saved: `$SLATE_HOME/connections`, or
/// `~/.slate/connections`.
pub fn connections_dir() -> Result<PathBuf, String> {
    let home = match std::env::var_os("SLATE_HOME") {
        Some(home) => PathBuf::from(home),
        None => PathBuf::from(std::env::var_os("HOME").ok_or("HOME isn't set")?).join(".slate"),
    };
    Ok(home.join("connections"))
}

fn check_name(name: &str) -> Result<(), String> {
    let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if name.is_empty() || name.starts_with('.') || !name.chars().all(fine) {
        return Err(format!("connection name {name:?} should be letters, digits, '-', '_' or '.'"));
    }
    Ok(())
}

impl Connection {
    /// Saves it as `<dir>/<name>.json`, readable only by this user: it holds
    /// the token.
    pub fn save(&self, dir: &Path, name: &str) -> Result<PathBuf, String> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        check_name(name)?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|error| format!("making {}: {error}", dir.display()))?;
        let path = dir.join(format!("{name}.json"));
        let text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        let partial = dir.join(format!("{name}.json.partial"));
        let _ = std::fs::remove_file(&partial);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&partial)
            .map_err(|error| format!("writing {}: {error}", partial.display()))?;
        std::io::Write::write_all(&mut file, text.as_bytes()).map_err(|error| error.to_string())?;
        std::fs::rename(&partial, &path).map_err(|error| format!("writing {}: {error}", path.display()))?;
        Ok(path)
    }

    pub fn load(dir: &Path, name: &str) -> Result<Self, String> {
        check_name(name)?;
        let path = dir.join(format!("{name}.json"));
        let text = std::fs::read_to_string(&path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => format!("no connection called {name:?}; make one with slate connect"),
            _ => format!("reading {}: {error}", path.display()),
        })?;
        serde_json::from_str(&text).map_err(|error| format!("reading {}: {error}", path.display()))
    }
}

/// A new token: 32 bytes from the system's secure random source, in hex.
pub fn new_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .map_err(|error| format!("reading /dev/urandom for a token: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// A port on the Mac's loopback that nothing is listening on now.
pub fn free_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|error| format!("finding a free port: {error}"))?;
    listener.local_addr().map(|address| address.port()).map_err(|error| error.to_string())
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

/// `adb`, with `-s <serial>` when there's one.
fn adb(serial: &Option<String>, args: &[&str]) -> Vec<String> {
    let mut all = Vec::new();
    if let Some(serial) = serial {
        all.extend(["-s".to_owned(), serial.clone()]);
    }
    all.extend(strings(args));
    all
}

/// The launch values as `am start` string extras. `adb shell` runs its words
/// through the device's shell, where one starting with `#` begins a comment,
/// so each value is quoted for it.
pub fn extras(look: &BTreeMap<String, String>) -> Vec<String> {
    look.iter().flat_map(|(name, value)| ["--es".to_owned(), name.clone(), format!("'{value}'")]).collect()
}

/// The `-e` object of `devicectl device process launch`: the token, the port
/// and the look, with `TZ` for its zone.
pub fn device_env(token: &str, port: u16, look: &BTreeMap<String, String>) -> String {
    let mut env = serde_json::Map::from_iter([
        (ENV_PORT.to_owned(), port.to_string().into()),
        (ENV_TOKEN.to_owned(), token.into()),
    ]);
    env.extend(look.iter().map(|(name, value)| (name.clone(), value.as_str().into())));
    if let Some(zone) = look.get(Key::Zone.env()) {
        env.insert("TZ".to_owned(), zone.as_str().into());
    }
    serde_json::Value::Object(env).to_string()
}

/// Makes the link to the app, launching it first unless told to attach, and
/// gives the connection before anything has answered on it.
pub fn link(
    args: &ConnectArgs,
    look: &Look,
    token: &str,
    tools: &mut dyn Tools,
    logs: &Path,
) -> Result<Connection, String> {
    let launch = !args.attach;
    let kept: BTreeMap<String, String> =
        look.values().map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
    let connection =
        |port, link| Connection { port, token: token.to_owned(), link, app: String::new(), look: kept.clone() };
    if let Some(package) = &args.android {
        let serial = &args.serial;
        if launch {
            let resolved = tools.run(
                "adb",
                &adb(
                    serial,
                    &[
                        "shell",
                        "cmd",
                        "package",
                        "resolve-activity",
                        "--brief",
                        "-c",
                        "android.intent.category.LAUNCHER",
                        package,
                    ],
                ),
                &[],
            )?;
            let activity = resolved.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or_default();
            if !activity.contains('/') {
                return Err(format!("{package} has no launcher activity on the device ({})", resolved.trim()));
            }
            let mut start =
                adb(serial, &["shell", "am", "start", "-S", "-W", "-n", activity, "--es", ENV_TOKEN, token]);
            start.extend(extras(&kept));
            let started = tools.run("adb", &start, &[])?;
            // `am start` reports a bad component on stdout and still exits 0.
            if let Some(error) = started.lines().find(|line| line.starts_with("Error")) {
                return Err(format!("am start {activity}: {}", error.trim()));
            }
        }
        let socket = format!("localabstract:{}", android_socket(package));
        let forwarded = tools.run("adb", &adb(serial, &["forward", "tcp:0", &socket]), &[])?;
        let port =
            forwarded.trim().parse().map_err(|_| format!("adb forward gave {:?}, not a port", forwarded.trim()))?;
        return Ok(connection(
            port,
            Link::Android { serial: serial.clone(), package: package.clone(), launched: launch },
        ));
    }
    if let Some(bundle) = &args.simulator {
        let device = args.device.clone().unwrap_or_else(|| "booted".to_owned());
        let port = match (args.port, launch) {
            (Some(port), _) => port,
            (None, true) => free_port()?,
            // Not known yet: `run` finds the port of the server that takes the
            // token, since a simulator shares the Mac's loopback with other
            // simulators' apps.
            (None, false) => FIRST_PORT,
        };
        if launch {
            let mut env = vec![
                (format!("SIMCTL_CHILD_{ENV_TOKEN}"), token.to_owned()),
                (format!("SIMCTL_CHILD_{ENV_PORT}"), port.to_string()),
            ];
            env.extend(look.env().into_iter().map(|(name, value)| (format!("SIMCTL_CHILD_{name}"), value)));
            tools.run(
                "xcrun",
                &strings(&["simctl", "launch", "--terminate-running-process", &device, bundle]),
                &env,
            )?;
        }
        return Ok(connection(port, Link::Simulator { device, bundle: bundle.clone(), launched: launch }));
    }
    if let Some(bundle) = &args.ios {
        let udid = args.udid.clone().ok_or("--ios needs --udid, the phone's id (xcrun devicectl list devices)")?;
        let device_port = args.port.unwrap_or(FIRST_PORT);
        if launch {
            let env = device_env(token, device_port, &kept);
            tools.run(
                "xcrun",
                &strings(&[
                    "devicectl",
                    "device",
                    "process",
                    "launch",
                    "--device",
                    &udid,
                    "--terminate-existing",
                    "-e",
                    &env,
                    bundle,
                ]),
                &[],
            )?;
        }
        let port = free_port()?;
        let iproxy_pid = tools.start(
            "iproxy",
            &strings(&[&format!("{port}:{device_port}"), "-u", &udid]),
            &[],
            &logs.join(format!("iproxy-{port}.log")),
        )?;
        return Ok(connection(
            port,
            Link::Ios { udid, bundle: bundle.clone(), iproxy_pid, app_pid: None, device_port: Some(device_port) },
        ));
    }
    if args.app.is_empty() {
        let port = args.port.ok_or("--mac without an app to launch attaches to one: give its --port and --token")?;
        return Ok(connection(port, Link::Mac { app_pid: None }));
    }
    let port = match args.port {
        Some(port) => port,
        None => free_port()?,
    };
    let (program, rest) = args.app.split_first().ok_or("no app to launch")?;
    // An .app, or an archive of one, launches its executable.
    let program = &crate::builds::program(program).map_err(|problem| problem.to_string())?;
    let mut env = vec![(ENV_TOKEN.to_owned(), token.to_owned()), (ENV_PORT.to_owned(), port.to_string())];
    if !args.shown {
        env.push((ENV_ENABLED.to_owned(), "1".to_owned()));
    }
    if let Some(size) = args.size {
        env.push((ENV_SIZE.to_owned(), size.to_string()));
    }
    env.extend(look.env());
    let name = Path::new(program).file_name().map_or("app".into(), |name| name.to_string_lossy());
    let app_pid = tools.start(program, rest, &env, &logs.join(format!("{name}-{port}.log")))?;
    Ok(connection(port, Link::Mac { app_pid: Some(app_pid) }))
}

/// Asks `GET /info` until the server answers or `timeout` runs out, and
/// checks it speaks a protocol this `slate` knows.
pub fn wait_for_info(client: &Client, timeout: Duration) -> Result<Info, String> {
    let start = Instant::now();
    loop {
        match client.info() {
            Ok(info) if info.protocol == PROTOCOL => return Ok(info),
            Ok(info) => {
                return Err(format!(
                    "{} speaks protocol {}; this slate knows protocol {PROTOCOL}",
                    info.server, info.protocol
                ));
            }
            // Nothing listening yet, or adb's forward took the connection
            // before the app's socket was there.
            Err(Failure::Unreachable(why)) if start.elapsed() < timeout => {
                let _ = why;
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(Failure::Unreachable(why)) => {
                return Err(format!("the app's server didn't answer in {:.1}s: {why}", timeout.as_secs_f32()));
            }
            Err(Failure::Server { code, .. }) if code == "unauthorized" => {
                return Err("the app's server turned the token down (unauthorized): pass the token the app was \
                     launched with, or the one a debug build printed in its \"slate: serving on\" line"
                    .into());
            }
            Err(failure) => return Err(format!("GET /info: {failure}")),
        }
    }
}

/// How long one port gets to answer while [`find_server`] looks.
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// The port among `ports` whose server takes `token`, for an app that's
/// serving already on the Mac's loopback. Without `SLATE_PORT` an app binds
/// the first free port of 7528-7537, so apps on several simulators each have
/// a different one, and only the app's own token tells which is which.
/// Looks again every 200 ms until `timeout`, in case the app is still
/// starting.
pub fn find_server(ports: &[u16], token: &str, timeout: Duration) -> Result<u16, String> {
    let start = Instant::now();
    loop {
        let mut refused = Vec::new();
        for &port in ports {
            match Client::with_timeout(port, token, PROBE_TIMEOUT).info() {
                Ok(_) => return Ok(port),
                Err(Failure::Server { code, .. }) if code == "unauthorized" => refused.push(port.to_string()),
                Err(_) => {}
            }
        }
        if start.elapsed() >= timeout {
            let range = match ports {
                [only] => format!("port {only}"),
                [first, .., last] => format!("ports {first}-{last}"),
                [] => "no ports".to_owned(),
            };
            return Err(if refused.is_empty() {
                format!(
                    "no app's server answered on {range} in {:.1}s: is the app running and serving?",
                    timeout.as_secs_f32()
                )
            } else {
                format!(
                    "no server on {range} takes that token ({} {} turned it down): pass the token the app was \
                     launched with, or the one a debug build printed in its \"slate: serving on\" line, or its --port",
                    if refused.len() == 1 { "port" } else { "ports" },
                    refused.join(", ")
                )
            });
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Undoes a connection: removes the port forward, stops `iproxy`, and stops
/// the app when `slate connect` launched it, unless `keep_app`.
pub fn unlink(connection: &Connection, keep_app: bool, tools: &mut dyn Tools) -> Vec<String> {
    let mut problems = Vec::new();
    let mut run = |tools: &mut dyn Tools, program: &str, args: Vec<String>| {
        if let Err(problem) = tools.run(program, &args, &[]) {
            problems.push(problem);
        }
    };
    match &connection.link {
        Link::Android { serial, package, launched } => {
            run(tools, "adb", adb(serial, &["forward", "--remove", &format!("tcp:{}", connection.port)]));
            if *launched && !keep_app {
                run(tools, "adb", adb(serial, &["shell", "am", "force-stop", package]));
            }
        }
        Link::Ios { udid, iproxy_pid, app_pid, .. } => {
            if let (Some(pid), false) = (app_pid, keep_app) {
                let pid = pid.to_string();
                run(
                    tools,
                    "xcrun",
                    strings(&["devicectl", "device", "process", "terminate", "--device", udid, "--pid", &pid]),
                );
            }
            tools.stop(*iproxy_pid);
        }
        Link::Simulator { device, bundle, launched } => {
            if *launched && !keep_app {
                run(tools, "xcrun", strings(&["simctl", "terminate", device, bundle]));
            }
        }
        Link::Mac { app_pid } => {
            if let (Some(pid), false) = (app_pid, keep_app) {
                tools.stop(*pid);
            }
        }
    }
    problems
}

/// `slate connect`.
pub fn run(args: &ConnectArgs) -> Result<(), String> {
    let dir = connections_dir()?;
    check_name(&args.name)?;
    // Attaching launches nothing, so there's nothing to give a time and look.
    let attaches = args.attach || (args.mac && args.app.is_empty());
    if attaches && !args.look.look().is_empty() {
        return Err("--time, --zone, --appearance, --accent, --text-size and --locale are given at launch, \
                    and attaching launches nothing"
            .into());
    }
    let look = if attaches { Look::default() } else { crate::config::look(args.config.as_deref(), &args.look.look())? };
    let token = match &args.token {
        Some(token) if token_is_valid(token) => token.clone(),
        Some(_) => return Err("--token should be 32 to 256 letters, digits, - or _".into()),
        None if args.attach || (args.app.is_empty() && args.mac) => {
            return Err("attaching needs --token: the one the app was launched with, or the one a debug build \
                 printed in its \"slate: serving on\" line"
                .into());
        }
        None => new_token()?,
    };
    if let Ok(old) = Connection::load(&dir, &args.name) {
        for problem in unlink(&old, false, &mut System) {
            eprintln!("slate: dropping the old {:?} connection: {problem}", args.name);
        }
    }
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs).map_err(|error| format!("making {}: {error}", logs.display()))?;
    let mut connection = link(args, &look, &token, &mut System, &logs)?;
    if let Link::Simulator { launched: false, .. } = connection.link
        && args.port.is_none()
    {
        let ports: Vec<u16> = (FIRST_PORT..=LAST_PORT).collect();
        connection.port = find_server(&ports, &token, Duration::from_millis(args.timeout))?;
    }
    let info = match wait_for_info(&connection.client(), Duration::from_millis(args.timeout)) {
        Ok(info) => info,
        Err(problem) => {
            let _ = unlink(&connection, false, &mut System);
            return Err(problem);
        }
    };
    connection.app = info.describe();
    if let Link::Ios { app_pid, .. } = &mut connection.link
        && !args.attach
    {
        *app_pid = Some(info.pid);
    }
    connection.save(&dir, &args.name)?;
    println!("connected to {} on 127.0.0.1:{} as {:?}", connection.app, connection.port, args.name);
    Ok(())
}

/// `slate disconnect`.
pub fn disconnect(name: &str, keep_app: bool) -> Result<(), String> {
    let dir = connections_dir()?;
    let connection = Connection::load(&dir, name)?;
    let problems = unlink(&connection, keep_app, &mut System);
    std::fs::remove_file(dir.join(format!("{name}.json"))).map_err(|error| format!("removing {name}.json: {error}"))?;
    if problems.is_empty() {
        println!("disconnected {name:?} ({})", connection.app);
        Ok(())
    } else {
        Err(format!("disconnected {name:?}, but: {}", problems.join("; ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Reply};
    use clap::Parser;

    /// Answers each tool with the next scripted output and keeps the calls.
    #[derive(Default)]
    struct Script {
        outputs: Vec<Result<String, String>>,
        calls: Vec<String>,
        stopped: Vec<u32>,
    }

    impl Tools for Script {
        fn run(&mut self, program: &str, args: &[String], env: &[(String, String)]) -> Result<String, String> {
            let env: Vec<String> = env.iter().map(|(name, value)| format!("{name}={value} ")).collect();
            self.calls.push(format!("{}{program} {}", env.concat(), args.join(" ")));
            if self.outputs.is_empty() { Ok(String::new()) } else { self.outputs.remove(0) }
        }

        fn start(&mut self, program: &str, args: &[String], env: &[(String, String)], _: &Path) -> Result<u32, String> {
            let env: Vec<String> = env.iter().map(|(name, value)| format!("{name}={value} ")).collect();
            self.calls.push(format!("start {}{program} {}", env.concat(), args.join(" ")));
            Ok(777)
        }

        fn stop(&mut self, pid: u32) {
            self.stopped.push(pid);
        }
    }

    fn args(line: &[&str]) -> ConnectArgs {
        match crate::Cli::try_parse_from(["slate", "connect"].iter().chain(line)).unwrap().command {
            crate::Command::Connect(args) => args,
            other => panic!("not a connect: {other:?}"),
        }
    }

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn android_launches_with_the_token_then_forwards_a_port() {
        let mut script = Script {
            outputs: vec![
                Ok("priority=0 preferredOrder=0\ncom.example.app/.MainActivity\n".into()),
                Ok("Starting: Intent { cmp=com.example.app/.MainActivity }\nStatus: ok\n".into()),
                Ok("53122\n".into()),
            ],
            ..Default::default()
        };
        let connection = link(
            &args(&["--android", "com.example.app", "--serial", "emu-1"]),
            &Look::default(),
            TOKEN,
            &mut script,
            Path::new("/tmp"),
        )
        .unwrap();
        assert_eq!(
            script.calls,
            [
                "adb -s emu-1 shell cmd package resolve-activity --brief -c android.intent.category.LAUNCHER com.example.app",
                &format!("adb -s emu-1 shell am start -S -W -n com.example.app/.MainActivity --es SLATE_TOKEN {TOKEN}"),
                "adb -s emu-1 forward tcp:0 localabstract:slate_com.example.app",
            ]
        );
        assert_eq!(connection.port, 53122);
        assert_eq!(
            connection.link,
            Link::Android { serial: Some("emu-1".into()), package: "com.example.app".into(), launched: true }
        );
        unlink(&connection, false, &mut script);
        assert_eq!(
            script.calls[3..],
            ["adb -s emu-1 forward --remove tcp:53122", "adb -s emu-1 shell am force-stop com.example.app"]
        );
    }

    #[test]
    fn android_reports_a_launch_am_turned_down() {
        let mut script = Script {
            outputs: vec![Ok("com.example.app/.Main\n".into()), Ok("Error: Activity class does not exist.\n".into())],
            ..Default::default()
        };
        let problem =
            link(&args(&["--android", "com.example.app"]), &Look::default(), TOKEN, &mut script, Path::new("/tmp"))
                .unwrap_err();
        assert!(problem.contains("does not exist"), "{problem}");
        let mut script = Script { outputs: vec![Ok("No activity found\n".into())], ..Default::default() };
        let problem = link(&args(&["--android", "com.nope"]), &Look::default(), TOKEN, &mut script, Path::new("/tmp"))
            .unwrap_err();
        assert!(problem.contains("no launcher activity"), "{problem}");
    }

    #[test]
    fn android_attach_only_forwards_and_leaves_the_app_running() {
        let mut script = Script { outputs: vec![Ok("6000".into())], ..Default::default() };
        let connection = link(
            &args(&["--android", "com.example.app", "--attach", "--token", TOKEN]),
            &Look::default(),
            TOKEN,
            &mut script,
            Path::new("/"),
        )
        .unwrap();
        assert_eq!(script.calls, ["adb forward tcp:0 localabstract:slate_com.example.app"]);
        unlink(&connection, false, &mut script);
        assert_eq!(script.calls[1..], ["adb forward --remove tcp:6000"]);
    }

    #[test]
    fn a_simulator_gets_the_token_and_port_through_simctl_child_variables() {
        let mut script = Script::default();
        let connection = link(
            &args(&["--simulator", "com.example.app", "--port", "7600"]),
            &Look::default(),
            TOKEN,
            &mut script,
            Path::new("/"),
        )
        .unwrap();
        assert_eq!(
            script.calls,
            [format!(
                "SIMCTL_CHILD_SLATE_TOKEN={TOKEN} SIMCTL_CHILD_SLATE_PORT=7600 xcrun simctl launch --terminate-running-process booted com.example.app"
            )]
        );
        assert_eq!(connection.port, 7600);
        unlink(&connection, false, &mut script);
        assert_eq!(script.calls[1], "xcrun simctl terminate booted com.example.app");
    }

    #[test]
    fn every_launch_carries_the_time_and_look_and_the_connection_keeps_them() {
        let mut look = Look::default();
        for (key, value) in [(Key::Zone, "UTC"), (Key::Accent, "#1e88e5")] {
            look.set(key, value).unwrap();
        }
        let launch = |line: &[&str], outputs: Vec<Result<String, String>>| {
            let mut script = Script { outputs, ..Script::default() };
            let connection = link(&args(line), &look, TOKEN, &mut script, Path::new("/tmp")).unwrap();
            assert_eq!(connection.look["SLATE_ACCENT"], "#1e88e5");
            script.calls
        };
        let calls = launch(
            &["--android", "com.example.app"],
            vec![Ok("com.example.app/.Main\n".into()), Ok(String::new()), Ok("53122\n".into())],
        );
        // Quoted for the device's shell, where # starts a comment; no TZ.
        let extras = format!("--es SLATE_TOKEN {TOKEN} --es SLATE_ACCENT '#1e88e5' --es SLATE_ZONE 'UTC'");
        assert!(calls[1].ends_with(&extras), "{}", calls[1]);
        let calls = launch(&["--simulator", "com.example.app"], Vec::new());
        for value in ["SIMCTL_CHILD_SLATE_ZONE=UTC ", "SIMCTL_CHILD_SLATE_ACCENT=#1e88e5 ", "SIMCTL_CHILD_TZ=UTC "] {
            assert!(calls[0].contains(value), "{}", calls[0]);
        }
        let calls = launch(&["--ios", "com.example.app", "--udid", "U1"], Vec::new());
        for value in [r##""SLATE_ACCENT":"#1e88e5""##, r#""SLATE_ZONE":"UTC""#, r#""TZ":"UTC""#] {
            assert!(calls[0].contains(value), "{}", calls[0]);
        }
        let calls = launch(&["--mac", "--", "app"], Vec::new());
        assert!(calls[0].contains("SLATE_ZONE=UTC SLATE_ACCENT=#1e88e5 TZ=UTC app"), "{}", calls[0]);
    }

    #[test]
    fn a_phone_is_launched_with_devicectl_and_reached_through_iproxy() {
        let mut script = Script::default();
        let mut connection = link(
            &args(&["--ios", "com.example.app", "--udid", "U1"]),
            &Look::default(),
            TOKEN,
            &mut script,
            Path::new("/tmp"),
        )
        .unwrap();
        assert_eq!(
            script.calls[0],
            format!(
                "xcrun devicectl device process launch --device U1 --terminate-existing -e {{\"SLATE_PORT\":\"7528\",\"SLATE_TOKEN\":\"{TOKEN}\"}} com.example.app"
            )
        );
        assert_eq!(script.calls[1], format!("start iproxy {}:7528 -u U1", connection.port));
        if let Link::Ios { app_pid, device_port, .. } = &mut connection.link {
            assert_eq!(*device_port, Some(7528), "kept for a relaunch");
            *app_pid = Some(4182);
        }
        unlink(&connection, false, &mut script);
        assert_eq!(script.calls[2], "xcrun devicectl device process terminate --device U1 --pid 4182");
        assert_eq!(script.stopped, [777], "iproxy stops");
    }

    #[test]
    fn a_mac_app_is_launched_hidden_with_the_token_and_a_port() {
        let mut script = Script::default();
        let connection = link(
            &args(&["--mac", "--port", "7700", "--size", "800x600", "--", "app", "-v"]),
            &Look::default(),
            TOKEN,
            &mut script,
            Path::new("/"),
        )
        .unwrap();
        assert_eq!(
            script.calls,
            [format!("start SLATE_TOKEN={TOKEN} SLATE_PORT=7700 SLATE=1 SLATE_SIZE=800x600 app -v")]
        );
        unlink(&connection, true, &mut script);
        assert!(script.stopped.is_empty(), "--keep-app leaves it");
        unlink(&connection, false, &mut script);
        assert_eq!(script.stopped, [777]);
        let shown = link(
            &args(&["--mac", "--shown", "--", "app"]),
            &Look::default(),
            TOKEN,
            &mut Script::default(),
            Path::new("/"),
        )
        .unwrap();
        assert_ne!(shown.port, 0);
        let attach = link(
            &args(&["--mac", "--port", "7528", "--token", TOKEN]),
            &Look::default(),
            TOKEN,
            &mut script,
            Path::new("/"),
        )
        .unwrap();
        assert_eq!(attach.link, Link::Mac { app_pid: None });
    }

    #[test]
    fn connect_takes_exactly_one_kind_of_app() {
        let parse = |line: &[&str]| crate::Cli::try_parse_from(["slate", "connect"].iter().chain(line));
        assert!(parse(&[]).is_err());
        assert!(parse(&["--android", "a", "--simulator", "b"]).is_err());
        assert!(parse(&["--android", "a", "--", "app"]).is_err(), "an app to launch is for --mac");
        assert!(parse(&["--ios", "com.example.app"]).is_err(), "a phone needs its udid");
        assert_eq!(args(&["--mac"]).name, DEFAULT_NAME);
    }

    #[test]
    fn connections_are_saved_for_this_user_only_and_read_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let connections = dir.path().join("connections");
        let connection = Connection {
            port: 7528,
            token: TOKEN.into(),
            link: Link::Simulator { device: "booted".into(), bundle: "com.example.app".into(), launched: true },
            app: "Example".into(),
            look: BTreeMap::new(),
        };
        let path = connection.save(&connections, "phone").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&connections).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(Connection::load(&connections, "phone").unwrap(), connection);
        connection.save(&connections, "phone").unwrap();
        assert!(Connection::load(&connections, "tablet").unwrap_err().contains("slate connect"));
        assert!(connection.save(&connections, "../up").is_err());
    }

    #[test]
    fn tokens_are_new_each_time_and_valid() {
        let (a, b) = (new_token().unwrap(), new_token().unwrap());
        assert_ne!(a, b);
        assert_eq!(a.len(), 64);
        assert!(token_is_valid(&a));
    }

    #[test]
    fn waits_for_info_until_the_server_is_up() {
        let port = free_port().unwrap();
        let client = Client::new(port, TOKEN);
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
            let (mut stream, _) = listener.accept().unwrap();
            let body = crate::fake::info(&[]).to_string();
            let mut buffer = [0; 4096];
            let _ = std::io::Read::read(&mut stream, &mut buffer);
            let reply = format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            std::io::Write::write_all(&mut stream, reply.as_bytes()).unwrap();
        });
        let info = wait_for_info(&client, Duration::from_secs(10)).unwrap();
        assert_eq!(info.pid, 4182);
        late.join().unwrap();
    }

    #[test]
    fn finds_the_server_that_takes_the_token_among_several() {
        let other = Fake::start(|_| Reply::error(401, "unauthorized", "no"));
        let ours = Fake::start(|_| Reply::json(200, crate::fake::info(&[])));
        let silent = free_port().unwrap();
        let port = find_server(&[silent, other.port, ours.port], TOKEN, Duration::from_secs(5)).unwrap();
        assert_eq!(port, ours.port);
    }

    #[test]
    fn finding_no_server_says_why() {
        let other = Fake::start(|_| Reply::error(401, "unauthorized", "no"));
        let problem = find_server(&[other.port], TOKEN, Duration::from_millis(300)).unwrap_err();
        assert!(problem.contains(&format!("port {} turned it down", other.port)), "{problem}");
        let silent = free_port().unwrap();
        let problem = find_server(&[silent], TOKEN, Duration::from_millis(300)).unwrap_err();
        assert!(problem.contains("no app's server answered"), "{problem}");
    }

    #[test]
    fn info_problems_say_what_to_do() {
        let fake = Fake::start(|_| Reply::error(401, "unauthorized", "no"));
        let problem = wait_for_info(&Client::new(fake.port, TOKEN), Duration::from_secs(5)).unwrap_err();
        assert!(problem.contains("serving on"), "{problem}");
        let fake = Fake::start(|_| {
            let mut info = crate::fake::info(&[]);
            info["protocol"] = 2.into();
            Reply::json(200, info)
        });
        let problem = wait_for_info(&Client::new(fake.port, TOKEN), Duration::from_secs(5)).unwrap_err();
        assert!(problem.contains("protocol 2; this slate knows protocol 1"), "{problem}");
        let silent = Client::new(free_port().unwrap(), TOKEN);
        assert!(wait_for_info(&silent, Duration::from_millis(300)).unwrap_err().contains("didn't answer"));
    }
}
