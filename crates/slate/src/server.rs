//! The server a GPUI app runs inside itself, `docs/protocol.md`: the window's
//! accessibility tree, the steps a steps file has, waits and shots, over
//! HTTP on the Mac's loopback.
//!
//! A thread takes the connections, one at a time, and checks each request's
//! `Host`, `Origin` and token before it reads the body. It hands the request
//! to a task on GPUI's main thread, which answers it with the same code
//! `slate drive` plays a steps file with, and writes the answer back.
//!
//! Debug builds serve always, with a token they make and print when the app
//! was launched without `SLATE_TOKEN`. Release builds serve only when
//! launched with `SLATE_TOKEN`; launched without it they open no port and
//! print nothing. Every request needs the token, and the server binds
//! 127.0.0.1 only.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gpui_kit::{AnyWindowHandle, App, AppContext as _, AsyncApp};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::steps::{SETTLE, Step, WaitWindow};
use crate::tree::{Node, Target, Tree, is_read_ref};
use crate::wire::{self, ENV_PORT, ENV_TOKEN, ErrorBody, ErrorDetail, FIRST_PORT, Info, LAST_PORT, PROTOCOL};

/// The largest request body the server reads.
const MAX_BODY: usize = 1 << 20;
/// The most a request line and its headers may take.
const MAX_HEAD: usize = 16 << 10;
/// How long a connection may take to send its request.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// A `POST /wait`'s timeout when it gives none, and the most it may give.
const WAIT_TIMEOUT: u64 = 5000;
const MAX_WAIT_TIMEOUT: u64 = 120_000;

/// Starts serving the window, if this build serves. Says on stderr where it
/// serves, or why it doesn't. Gives whether it serves.
pub(crate) fn start(handle: AnyWindowHandle, cx: &mut App) -> bool {
    let (token, made) = match plan(cfg!(debug_assertions), std::env::var(ENV_TOKEN), new_token) {
        Plan::Serve { token, made } => (token, made),
        Plan::Refuse(problem) => {
            eprintln!("slate: not serving: {problem}");
            return false;
        }
        Plan::Off => return false,
    };
    let listener = match bind(std::env::var(ENV_PORT).ok().as_deref()) {
        Ok(listener) => listener,
        Err(problem) => {
            eprintln!("slate: not serving: {problem}");
            return false;
        }
    };
    let port = listener.local_addr().map(|address| address.port()).unwrap_or_default();
    if made {
        eprintln!("slate: serving on 127.0.0.1:{port} with token {token}");
    } else {
        eprintln!("slate: serving on 127.0.0.1:{port}");
    }
    let (requests, incoming) = async_channel::unbounded::<(Request, mpsc::Sender<Reply>)>();
    let thread =
        std::thread::Builder::new().name("slate server".into()).spawn(move || listen(&listener, &token, &requests));
    if let Err(error) = thread {
        eprintln!("slate: not serving: {error}");
        return false;
    }
    cx.spawn(async move |cx| {
        let mut server = Server::default();
        while let Ok((request, reply)) = incoming.recv().await {
            let answer = server.answer(handle, &request, cx).await;
            let _ = reply.send(answer);
        }
    })
    .detach();
    true
}

/// What the build and the launch token make of the server.
#[derive(Debug, PartialEq)]
enum Plan {
    /// Serve, with the token the app was launched with or, `made`, one it
    /// made itself, which only a debug build does.
    Serve { token: String, made: bool },
    /// Serve nothing, and say why.
    Refuse(String),
    /// Serve nothing and say nothing: a release build launched without a
    /// token, as every copy in someone's hands is.
    Off,
}

/// Whether to serve, from the build and `SLATE_TOKEN`: a debug build always
/// serves, making a token with `make` when it was launched without one; a
/// release build serves only when launched with one. A token that isn't 32
/// to 256 letters, digits, `-` or `_` is the computer's mistake, and no
/// build serves with it.
fn plan(
    debug: bool,
    launched: Result<String, std::env::VarError>,
    make: impl FnOnce() -> Result<String, String>,
) -> Plan {
    let invalid = || Plan::Refuse(format!("{ENV_TOKEN} must be 32 to 256 letters, digits, - or _"));
    match launched {
        Ok(token) if wire::token_is_valid(&token) => Plan::Serve { token, made: false },
        Ok(_) | Err(std::env::VarError::NotUnicode(_)) => invalid(),
        Err(std::env::VarError::NotPresent) if !debug => Plan::Off,
        Err(std::env::VarError::NotPresent) => match make() {
            Ok(token) => Plan::Serve { token, made: true },
            Err(problem) => Plan::Refuse(problem),
        },
    }
}

/// Binds `SLATE_PORT` when it's given, else the first free port from 7528 to
/// 7537, on 127.0.0.1.
fn bind(port: Option<&str>) -> Result<TcpListener, String> {
    let at = |port: u16| TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    if let Some(port) = port {
        let port: u16 = port.parse().map_err(|_| format!("{ENV_PORT} must be a port number, not {port:?}"))?;
        return at(port).map_err(|_| format!("port {port} is in use"));
    }
    (FIRST_PORT..=LAST_PORT)
        .find_map(|port| at(port).ok())
        .ok_or_else(|| format!("ports {FIRST_PORT}-{LAST_PORT} are in use"))
}

/// 32 random bytes as hex.
fn new_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .map_err(|error| format!("reading /dev/urandom for a token: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Takes connections one at a time, until the app quits.
fn listen(listener: &TcpListener, token: &str, requests: &async_channel::Sender<(Request, mpsc::Sender<Reply>)>) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
        let reply = match read(&mut stream, token) {
            Ok(request) => {
                let (reply, answer) = mpsc::channel();
                if requests.send_blocking((request, reply)).is_err() {
                    return;
                }
                answer.recv().unwrap_or_else(|_| Reply::error(500, "internal", "the app stopped answering"))
            }
            Err(reply) => reply,
        };
        let _ = reply.write(&mut stream);
    }
}

/// A request that passed the checks.
#[derive(Debug)]
pub(crate) struct Request {
    method: String,
    path: String,
    /// The window `?window=` names; none for the main window.
    window: Option<String>,
    body: Vec<u8>,
}

/// Reads a request, checking its `Host`, `Origin` and token before its body.
fn read(stream: &mut TcpStream, token: &str) -> Result<Request, Reply> {
    let mut reader = BufReader::new(stream);
    let head = read_head(&mut reader)?;
    let (method, target, headers) = parse_head(&head)?;
    let length = check(&headers, token)?;
    let (path, window) = split_target(&target)?;
    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .map_err(|_| Reply::error(400, "bad_request", "the body is shorter than its length"))?;
    Ok(Request { method, path, window, body })
}

/// The request line and headers, up to the blank line.
fn read_head(reader: &mut impl BufRead) -> Result<String, Reply> {
    let mut head = String::new();
    loop {
        let before = head.len();
        let read = reader
            .take((MAX_HEAD - head.len().min(MAX_HEAD)) as u64 + 1)
            .read_line(&mut head)
            .map_err(|_| Reply::error(400, "bad_request", "the request isn't HTTP"))?;
        if head.len() > MAX_HEAD {
            return Err(Reply::error(431, "bad_request", "the request's headers are too long"));
        }
        if read == 0 || head[before..].trim_end_matches(['\r', '\n']).is_empty() {
            return Ok(head);
        }
    }
}

type Headers = Vec<(String, String)>;

fn parse_head(head: &str) -> Result<(String, String, Headers), Reply> {
    let mut lines = head.lines();
    let mut request = lines.next().unwrap_or_default().split_whitespace();
    let (Some(method), Some(target), Some(_)) = (request.next(), request.next(), request.next()) else {
        return Err(Reply::error(400, "bad_request", "the request isn't HTTP"));
    };
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    Ok((method.to_owned(), target.to_owned(), headers))
}

/// A request's path, and the window its query names.
fn split_target(target: &str) -> Result<(String, Option<String>), Reply> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let window = wire::query_window(query).map_err(bad)?;
    Ok((path.to_owned(), window))
}

/// The checks every request goes through, in the protocol's order: `Host`,
/// `Origin`, token, then the body's length, which it gives.
fn check(headers: &Headers, token: &str) -> Result<usize, Reply> {
    let header = |name: &str| headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());
    if !header("host").is_some_and(is_loopback) {
        return Err(Reply::error(403, "forbidden", "the Host must be 127.0.0.1, localhost or [::1]"));
    }
    if header("origin").is_some() {
        return Err(Reply::error(403, "forbidden", "a request from a web page can't reach this server"));
    }
    let given = header("authorization").and_then(|value| value.strip_prefix("Bearer ")).unwrap_or_default();
    if !same(given.trim().as_bytes(), token.as_bytes()) {
        return Err(Reply::error(401, "unauthorized", "the token is missing or wrong"));
    }
    let length = match header("content-length") {
        Some(length) => {
            length.parse().map_err(|_| Reply::error(400, "bad_request", "Content-Length isn't a number"))?
        }
        None => 0,
    };
    if length > MAX_BODY {
        return Err(Reply::error(413, "too_large", "the body is over 1 MiB"));
    }
    Ok(length)
}

/// Whether a `Host` header names the loopback, with any port.
fn is_loopback(host: &str) -> bool {
    let name = if host.starts_with('[') {
        host.split_inclusive(']').next().unwrap_or_default()
    } else {
        host.rsplit_once(':').map_or(host, |(name, _)| name)
    };
    matches!(name.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

/// Compares two tokens in time that doesn't depend on where they differ.
fn same(given: &[u8], token: &[u8]) -> bool {
    let mut differ = given.len() ^ token.len();
    for (index, byte) in token.iter().enumerate() {
        differ |= usize::from(given.get(index).copied().unwrap_or(!byte) ^ byte);
    }
    differ == 0
}

/// An answer, written with `Connection: close`.
#[derive(Debug)]
pub(crate) struct Reply {
    status: u16,
    content_type: &'static str,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn json(value: &impl serde::Serialize) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
        Reply { status: 200, content_type: "application/json", headers: Vec::new(), body }
    }

    fn error(status: u16, code: &str, message: impl Into<String>) -> Self {
        let body = ErrorBody { error: ErrorDetail { code: code.into(), message: message.into() } };
        Reply { status, ..Reply::json(&body) }
    }

    fn write(&self, stream: &mut impl Write) -> std::io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.status,
            reason(self.status),
            self.content_type,
            self.body.len()
        );
        for (name, value) in &self.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        stream.write_all(&self.body)?;
        stream.flush()
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        422 => "Unprocessable Content",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        _ => "Internal Server Error",
    }
}

/// What the server keeps between requests: the tree's `rev`.
#[derive(Default)]
struct Server {
    rev: u64,
    /// A hash of the tree last read, to tell when it changed.
    hash: Option<u64>,
    /// The `rev` of the last tree a `GET /tree` answered with, for the refs
    /// [`Tree::add_read_refs`] made in it.
    served: u64,
}

impl Server {
    /// Answers a request on the window it names, `main` when it names none.
    async fn answer(&mut self, main: AnyWindowHandle, request: &Request, cx: &mut AsyncApp) -> Reply {
        let handle = match named(main, request.window.as_deref(), cx) {
            Ok(handle) => handle,
            Err(reply) => return reply,
        };
        let result = match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/info") => info(handle, cx).map(|info| Reply::json(&info)),
            ("GET", "/tree") => self.tree(main, handle, cx).await,
            ("GET", "/shot") => shot(handle, cx).await,
            ("GET", "/idle") => idle(handle, cx).await,
            ("POST", "/act") => self.act(handle, &request.body, cx).await,
            ("POST", "/wait") => self.wait(main, handle, &request.body, cx).await,
            (method, path) => Err(Reply::error(404, "no_endpoint", format!("there's no {method} {path}"))),
        };
        result.unwrap_or_else(|reply| reply)
    }

    /// The tree as it is now, after a frame, and its `rev`.
    async fn read(&mut self, handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<(Tree, u64), Reply> {
        crate::app::present(handle, cx);
        let tree = crate::drive::read_tree(handle, cx, |tree| Ok(tree.clone())).await.map_err(internal)?;
        let mut hasher = DefaultHasher::new();
        serde_json::to_string(&tree.nodes).unwrap_or_default().hash(&mut hasher);
        let hash = hasher.finish();
        if self.hash != Some(hash) {
            self.hash = Some(hash);
            self.rev += 1;
        }
        Ok((tree, self.rev))
    }

    async fn tree(
        &mut self,
        main: AnyWindowHandle,
        handle: AnyWindowHandle,
        cx: &mut AsyncApp,
    ) -> Result<Reply, Reply> {
        let (mut tree, rev) = self.read(handle, cx).await?;
        self.served = rev;
        // Under `slate pick`, the overlay over the window is in its tree.
        #[cfg(target_os = "macos")]
        if crate::pick::main() == Some(handle) {
            tree.nodes.extend(crate::pick::overlay_nodes(cx).await);
        }
        let window = window(handle, cx)?;
        let windows: Vec<_> = crate::drive::open_windows(main, cx).into_iter().map(|(_, open)| open).collect();
        Ok(Reply::json(&json!({ "rev": rev, "window": window, "nodes": tree.nodes, "windows": windows })))
    }

    async fn act(&mut self, handle: AnyWindowHandle, body: &[u8], cx: &mut AsyncApp) -> Result<Reply, Reply> {
        let value: Value =
            serde_json::from_slice(body).map_err(|error| bad(format!("the body isn't JSON: {error}")))?;
        let step = act_step(&value)?;
        if let Step::Menus(_) = step {
            return crate::drive::menu_bar().map(|bar| Reply::json(&json!({ "menus": bar }))).map_err(failed);
        }
        if let Step::CloseWindow(close) = &step {
            let closing = match &close.window {
                Some(name) => named(handle, Some(name), cx)?,
                None => handle,
            };
            crate::drive::close_window(closing, None, cx).map_err(internal)?;
            cx.background_executor().timer(SETTLE).await;
            return Ok(Reply::json(&json!({})));
        }
        let target = match &step {
            Step::Press(target) | Step::Focus(target) | Step::Clear(target) => Some(target),
            Step::SetValue(set) => Some(&set.node),
            _ => None,
        };
        let before = match target {
            Some(target) => Some(self.node(handle, target, &step, cx).await?),
            None => {
                self.check_refs(handle, &value, cx).await?;
                None
            }
        };
        // `slate` sends files to drop with their whole paths.
        let folder = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        crate::drive::act(handle, &step, &folder, cx).await.map_err(|problem| failure(&problem, target))?;
        cx.background_executor().timer(SETTLE).await;
        crate::app::present(handle, cx);
        let Some(before) = before else {
            return Ok(Reply::json(&json!({})));
        };
        let after = match before.node_ref {
            Some(node_ref) => {
                crate::drive::read_tree(handle, cx, |tree| Ok(tree.find(&Target::Ref(node_ref)).ok().cloned()))
                    .await
                    .ok()
                    .flatten()
            }
            None => None,
        };
        Ok(Reply::json(&json!({ "node": bare(after.unwrap_or(before)) })))
    }

    /// The node a node action acts on, checked for what the protocol answers
    /// before the app is asked: gone, disabled.
    async fn node(
        &mut self,
        handle: AnyWindowHandle,
        target: &Target,
        step: &Step,
        cx: &mut AsyncApp,
    ) -> Result<Node, Reply> {
        let (tree, rev) = self.read(handle, cx).await?;
        self.check_ref(target, rev)?;
        let node = tree.find(target).map_err(|problem| failure(&problem, Some(target)))?;
        if !node.enabled && matches!(step, Step::Press(_) | Step::Focus(_)) {
            return Err(Reply::error(422, "disabled", format!("{} is disabled", node.describe())));
        }
        Ok(node.clone())
    }

    /// Turns down any ref in the body that came from an older tree and that
    /// the server can't vouch for.
    async fn check_refs(&mut self, handle: AnyWindowHandle, body: &Value, cx: &mut AsyncApp) -> Result<(), Reply> {
        let mut refs = Vec::new();
        collect_refs(body, &mut refs);
        if !refs.iter().any(|node_ref| is_read_ref(*node_ref)) {
            return Ok(());
        }
        let (_, rev) = self.read(handle, cx).await?;
        refs.into_iter().try_for_each(|node_ref| self.check_ref(&Target::Ref(node_ref), rev))
    }

    /// A ref GPUI didn't give is good only in the tree it was read from.
    fn check_ref(&self, target: &Target, rev: u64) -> Result<(), Reply> {
        match target {
            Target::Ref(node_ref) if is_read_ref(*node_ref) && rev != self.served => {
                Err(Reply::error(409, "stale", format!("ref {node_ref} is from an older tree; read the tree again")))
            }
            _ => Ok(()),
        }
    }

    async fn wait(
        &mut self,
        main: AnyWindowHandle,
        handle: AnyWindowHandle,
        body: &[u8],
        cx: &mut AsyncApp,
    ) -> Result<Reply, Reply> {
        let wait: Wait = serde_json::from_slice(body).map_err(|error| bad(error.to_string()))?;
        let timeout = wait.timeout.unwrap_or(WAIT_TIMEOUT);
        if timeout > MAX_WAIT_TIMEOUT {
            return Err(bad(format!("timeout is {timeout} ms; at most {MAX_WAIT_TIMEOUT}")));
        }
        if let Some(name) = &wait.window {
            if wait.node.is_some() || wait.changed.is_some() || wait.idle {
                return Err(bad("give node, changed, idle or window, one of them"));
            }
            let for_window = WaitWindow { window: name.clone(), gone: wait.gone, timeout };
            Step::WaitForWindow(for_window.clone()).check().map_err(bad)?;
            return match crate::drive::wait_for_window(main, &for_window, cx).await {
                Ok(()) => Ok(Reply::json(&json!({}))),
                Err(problem) => Err(Reply::error(408, "timeout", problem)),
            };
        }
        match (&wait.node, wait.changed, wait.idle) {
            (Some(Target::Select(_)), _, _) => return Err(bad(SELECTOR)),
            (Some(_), None, false) | (None, Some(_), false) => {}
            (None, None, true) => {
                return match crate::drive::wait_for_idle(handle, timeout, cx).await.map_err(internal)? {
                    Ok(()) => Ok(Reply::json(&json!({}))),
                    Err(busy) => Err(Reply::error(408, "timeout", crate::idle::still_busy(&busy, timeout))),
                };
            }
            _ => return Err(bad("give node, changed, idle or window, one of them")),
        }
        let start = Instant::now();
        loop {
            let (tree, rev) = self.read(handle, cx).await?;
            match (&wait.node, wait.changed) {
                (Some(target), _) => {
                    let found = tree.matching(target).first().map(|node| bare((*node).clone()));
                    match (found, wait.gone) {
                        (Some(node), false) => return Ok(Reply::json(&json!({ "node": node }))),
                        (None, true) => return Ok(Reply::json(&json!({}))),
                        _ => {}
                    }
                }
                (None, Some(changed)) if rev != changed => return Ok(Reply::json(&json!({ "rev": rev }))),
                _ => {}
            }
            let waited = start.elapsed();
            if waited >= Duration::from_millis(timeout) {
                let message = match (&wait.node, wait.gone) {
                    (Some(target), false) => format!("no node is {} after {timeout} ms", target.describe()),
                    (Some(target), true) => format!("a node is still {} after {timeout} ms", target.describe()),
                    (None, _) => format!("the tree is still rev {rev} after {timeout} ms"),
                };
                return Err(Reply::error(408, "timeout", message));
            }
            cx.background_executor().timer(SETTLE.min(Duration::from_millis(timeout) - waited)).await;
        }
    }
}

/// The body of a `POST /wait`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wait {
    #[serde(default)]
    node: Option<Target>,
    #[serde(default)]
    gone: bool,
    #[serde(default)]
    changed: Option<u64>,
    #[serde(default)]
    idle: bool,
    /// A window's title or id, to wait until it's open (or with `gone`,
    /// closed).
    #[serde(default)]
    window: Option<String>,
    #[serde(default)]
    timeout: Option<u64>,
}

/// The window a request names, `main` when it names none, made the key
/// window when Slate keeps one (`mac::make_key`), so focus and keys follow
/// the window the test is in.
fn named(main: AnyWindowHandle, name: Option<&str>, cx: &mut AsyncApp) -> Result<AnyWindowHandle, Reply> {
    let handle = match name {
        None => main,
        Some(name) => match crate::drive::find_window(main, name, cx) {
            Ok(Some(handle)) => handle,
            Ok(None) => {
                let open = crate::drive::describe_windows(main, cx);
                return Err(Reply::error(404, "no_window", format!("no window is {name:?}: {open}")));
            }
            Err(problem) => return Err(Reply::error(409, "ambiguous", problem)),
        },
    };
    #[cfg(target_os = "macos")]
    if let Err(problem) = cx.update_window(handle, |_, window, _| crate::mac::follow_key(window)).unwrap_or(Ok(())) {
        eprintln!("slate: couldn't make the window key: {problem}");
    }
    Ok(handle)
}

const SELECTOR: &str = "a selector never comes to the server: read GET /tree, pick the node and send its ref";

/// The step a `POST /act` body is, if the server does it.
fn act_step(value: &Value) -> Result<Step, Reply> {
    let key = value.as_object().and_then(|form| form.keys().next()).cloned().unwrap_or_default();
    if let Some(endpoint) = endpoint(&key) {
        return Err(bad(format!("{key} isn't an act form; {endpoint}")));
    }
    if has_selector(value) {
        return Err(bad(SELECTOR));
    }
    let node_scroll = key == "scroll" && value["scroll"].get("direction").is_some();
    if node_scroll || (!key.is_empty() && !ACTS.contains(&key.as_str())) {
        let form = if node_scroll { "scroll_node" } else { key.as_str() };
        return Err(Reply::error(
            501,
            "unsupported",
            format!("a GPUI app doesn't do {form}; it does {}", ACTS.join(", ")),
        ));
    }
    let step: Step = serde_json::from_value(value.clone()).map_err(|error| bad(error.to_string()))?;
    if step.act_form().is_none() {
        return Err(bad(format!("{} isn't an act form", step.describe())));
    }
    step.check().map_err(bad)?;
    Ok(step)
}

/// Where a step that isn't an act form goes instead.
fn endpoint(key: &str) -> Option<&'static str> {
    Some(match key {
        "wait" => "the client sleeps for a wait",
        "until" | "idle" => "use POST /wait",
        "expect" | "tree" => "use GET /tree",
        "shot" | "compare" => "use GET /shot",
        "accessibility" => "use GET /tree and GET /shot, as slate doctor accessibility does",
        "wait_for_window" => "use POST /wait with window",
        _ => return None,
    })
}

/// The act forms a GPUI app does, by their key: every step but the six
/// that have their own endpoint.
const ACTS: [&str; 22] = [
    "key",
    "type",
    "click",
    "move",
    "scroll",
    "drag",
    "menu",
    "menus",
    "hover",
    "unhover",
    "long_press",
    "clear",
    "set_value",
    "choose",
    "drop",
    "resize",
    "press",
    "focus",
    "press_at",
    "move_to",
    "release",
    "close_window",
];

fn has_selector(value: &Value) -> bool {
    match value {
        Value::Object(form) => form.contains_key("select") || form.values().any(has_selector),
        Value::Array(items) => items.iter().any(has_selector),
        _ => false,
    }
}

fn collect_refs(value: &Value, refs: &mut Vec<u64>) {
    match value {
        Value::Object(form) => {
            if let Some(node_ref) = form.get("ref").and_then(Value::as_u64) {
                refs.push(node_ref);
            }
            form.values().for_each(|value| collect_refs(value, refs));
        }
        Value::Array(items) => items.iter().for_each(|value| collect_refs(value, refs)),
        _ => {}
    }
}

/// A node without its children, as an act or wait answers with.
fn bare(mut node: Node) -> Node {
    node.children.clear();
    node
}

fn bad(message: impl Into<String>) -> Reply {
    Reply::error(400, "bad_request", message)
}

fn internal(message: String) -> Reply {
    Reply::error(500, "internal", message)
}

fn failed(message: String) -> Reply {
    Reply::error(422, "failed", message)
}

/// The protocol's answer to a step that went wrong, by what `tree.rs` and
/// `act.rs` say.
fn failure(problem: &str, target: Option<&Target>) -> Reply {
    let problem = problem.strip_prefix("the node went stale: ").unwrap_or(problem);
    if problem.starts_with("no node is ") {
        return match target {
            Some(Target::Ref(_)) => Reply::error(409, "stale", problem),
            _ => Reply::error(404, "no_node", problem),
        };
    }
    let ambiguous = problem.split_once(" nodes are ").is_some_and(|(count, _)| count.parse::<usize>().is_ok());
    if ambiguous {
        return Reply::error(409, "ambiguous", problem);
    }
    if problem.contains("is out of the window's view") {
        return Reply::error(422, "out_of_view", problem);
    }
    if problem.contains(" can't take ") {
        return Reply::error(422, "no_action", problem);
    }
    if problem.starts_with("the window is gone") {
        return internal(problem.into());
    }
    failed(problem.into())
}

fn window(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<wire::Window, Reply> {
    cx.update_window(handle, |_, window, _| {
        let viewport = window.viewport_size();
        // A Mac window: nothing taps it by the OS, so its place isn't told.
        wire::Window {
            x: 0.,
            y: 0.,
            width: f32::from(viewport.width),
            height: f32::from(viewport.height),
            scale: window.scale_factor(),
        }
    })
    .map_err(|error| internal(format!("the window is gone: {error}")))
}

fn info(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<Info, Reply> {
    let [id, name, version, build] = bundle_info();
    let program = std::env::current_exe()
        .ok()
        .and_then(|path| path.file_stem().map(|stem| stem.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let name = if name.is_empty() { program.clone() } else { name };
    Ok(Info {
        protocol: PROTOCOL,
        server: format!("slate {}", env!("CARGO_PKG_VERSION")),
        kit: "gpui".into(),
        platform: "macos".into(),
        app: wire::App { id: if id.is_empty() { program } else { id }, name, version, build },
        pid: std::process::id(),
        mode: if cfg!(debug_assertions) { "debug" } else { "release" }.into(),
        window: window(handle, cx)?,
        act: ACTS.map(String::from).to_vec(),
        idle: true,
        windows: true,
        overlay: false,
        look: crate::apply::report(),
    })
}

/// Whether the window is idle now, and what keeps it from it if not.
async fn idle(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<Reply, Reply> {
    let busy = crate::drive::busy(handle, cx).await.map_err(internal)?;
    Ok(Reply::json(&wire::IdleAnswer { idle: busy.is_empty(), busy }))
}

#[cfg(target_os = "macos")]
fn bundle_info() -> [String; 4] {
    crate::mac::bundle_info()
}

#[cfg(not(target_os = "macos"))]
fn bundle_info() -> [String; 4] {
    Default::default()
}

/// The window as a PNG, rendered by the app when it can, else with
/// `screencapture -l`.
async fn shot(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<Reply, Reply> {
    crate::app::present(handle, cx);
    let path = std::env::temp_dir().join(format!("slate-shot-{}.png", std::process::id()));
    let shot = crate::drive::capture(handle, &path, cx)
        .await
        .map_err(|problem| Reply::error(501, "unsupported", format!("the app can't take its shot: {problem}")))?;
    let image = shot.image.unwrap_or(path);
    let bytes = std::fs::read(&image).map_err(|error| internal(format!("reading {}: {error}", image.display())));
    let _ = std::fs::remove_file(&image);
    Ok(Reply {
        status: 200,
        content_type: "image/png",
        headers: vec![(wire::SCALE_HEADER, shot.scale.to_string())],
        body: bytes?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> Headers {
        pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
    }

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn code(reply: &Reply) -> (u16, String) {
        let body: ErrorBody = serde_json::from_slice(&reply.body).expect("an error body");
        (reply.status, body.error.code)
    }

    #[test]
    fn takes_a_loopback_request_with_the_token() {
        let ok = headers(&[
            ("host", "127.0.0.1:7528"),
            ("authorization", &format!("Bearer {TOKEN}")),
            ("content-length", "12"),
        ]);
        assert_eq!(check(&ok, TOKEN).unwrap(), 12);
    }

    #[test]
    fn checks_host_then_origin_then_token() {
        let wrong_host = headers(&[("host", "evil.example:7528"), ("origin", "http://evil.example")]);
        assert_eq!(code(&check(&wrong_host, TOKEN).unwrap_err()), (403, "forbidden".into()));
        let origin = headers(&[("host", "localhost:9"), ("origin", "http://localhost")]);
        assert_eq!(code(&check(&origin, TOKEN).unwrap_err()), (403, "forbidden".into()));
        let no_token = headers(&[("host", "[::1]:7528")]);
        assert_eq!(code(&check(&no_token, TOKEN).unwrap_err()), (401, "unauthorized".into()));
        let short = headers(&[("host", "127.0.0.1"), ("authorization", "Bearer 0123")]);
        assert_eq!(code(&check(&short, TOKEN).unwrap_err()), (401, "unauthorized".into()));
        let no_host = headers(&[("authorization", &format!("Bearer {TOKEN}"))]);
        assert_eq!(code(&check(&no_host, TOKEN).unwrap_err()), (403, "forbidden".into()));
    }

    #[test]
    fn turns_down_a_wrong_token_of_any_shape() {
        let wrong = "fedcba9876543210fedcba9876543210";
        for authorization in [
            format!("Bearer {wrong}"),
            format!("Bearer {TOKEN}0"),
            format!("Bearer {}", &TOKEN[1..]),
            format!("Basic {TOKEN}"),
            format!("bearer {TOKEN}"),
            TOKEN.to_owned(),
            "Bearer ".to_owned(),
        ] {
            let request = headers(&[("host", "127.0.0.1"), ("authorization", &authorization)]);
            assert_eq!(code(&check(&request, TOKEN).unwrap_err()), (401, "unauthorized".into()), "{authorization}");
        }
    }

    fn made() -> Result<String, String> {
        Ok("made".repeat(16))
    }

    #[test]
    fn a_release_build_launched_without_a_token_serves_nothing_and_says_nothing() {
        let never = || -> Result<String, String> { panic!("a release build never makes a token") };
        assert_eq!(plan(false, Err(std::env::VarError::NotPresent), never), Plan::Off);
    }

    #[test]
    fn a_debug_build_launched_without_a_token_makes_one() {
        let served = plan(true, Err(std::env::VarError::NotPresent), made);
        assert_eq!(served, Plan::Serve { token: "made".repeat(16), made: true });
        let broken = || Err("reading /dev/urandom for a token: gone".to_owned());
        assert_eq!(
            plan(true, Err(std::env::VarError::NotPresent), broken),
            Plan::Refuse("reading /dev/urandom for a token: gone".into())
        );
    }

    #[test]
    fn any_build_launched_with_a_token_serves_with_it() {
        for debug in [true, false] {
            assert_eq!(plan(debug, Ok(TOKEN.into()), made), Plan::Serve { token: TOKEN.into(), made: false });
        }
    }

    #[test]
    fn no_build_serves_with_a_token_that_breaks_the_rules() {
        let refused = Plan::Refuse("SLATE_TOKEN must be 32 to 256 letters, digits, - or _".into());
        for debug in [true, false] {
            for token in ["", "short", &"a".repeat(31), &"a".repeat(257), &format!("{TOKEN} "), &format!("{TOKEN}/")] {
                assert_eq!(plan(debug, Ok(token.into()), made), refused, "{token:?}");
            }
            let not_unicode = std::env::VarError::NotUnicode(std::ffi::OsString::from("x"));
            assert_eq!(plan(debug, Err(not_unicode), made), refused);
        }
    }

    #[test]
    fn binds_the_loopback_only() {
        let listener = bind(Some("0")).unwrap();
        assert_eq!(listener.local_addr().unwrap().ip(), std::net::IpAddr::V4(Ipv4Addr::LOCALHOST));
    }

    #[test]
    fn turns_down_a_body_over_a_mebibyte() {
        let big = headers(&[
            ("host", "127.0.0.1"),
            ("authorization", &format!("Bearer {TOKEN}")),
            ("content-length", &(MAX_BODY + 1).to_string()),
        ]);
        assert_eq!(code(&check(&big, TOKEN).unwrap_err()), (413, "too_large".into()));
    }

    #[test]
    fn knows_the_loopback_names_with_any_port() {
        for host in ["127.0.0.1", "127.0.0.1:80", "localhost", "LOCALHOST:7530", "[::1]", "[::1]:7528"] {
            assert!(is_loopback(host), "{host}");
        }
        for host in ["127.0.0.2", "localhost.evil.example", "[::2]:7528", "", "example.com:7528"] {
            assert!(!is_loopback(host), "{host}");
        }
    }

    #[test]
    fn compares_tokens_whole() {
        assert!(same(TOKEN.as_bytes(), TOKEN.as_bytes()));
        assert!(!same(&TOKEN.as_bytes()[..31], TOKEN.as_bytes()));
        assert!(!same(format!("{TOKEN}0").as_bytes(), TOKEN.as_bytes()));
        assert!(!same(b"", TOKEN.as_bytes()));
    }

    #[test]
    fn reads_the_request_line_and_headers() {
        let raw = "POST /act?x=1 HTTP/1.1\r\nHost: 127.0.0.1:7528\r\nContent-Length: 2\r\n\r\n{}";
        let mut reader = BufReader::new(raw.as_bytes());
        let head = read_head(&mut reader).unwrap();
        let (method, target, headers) = parse_head(&head).unwrap();
        let (path, window) = split_target(&target).unwrap();
        assert_eq!((method.as_str(), path.as_str(), window), ("POST", "/act", None));
        assert!(headers.contains(&("content-length".into(), "2".into())));
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "{}");
    }

    #[test]
    fn reads_the_window_a_request_names() {
        let (path, window) = split_target("/tree?window=Accounts%20%26%20Sync").unwrap();
        assert_eq!((path.as_str(), window.as_deref()), ("/tree", Some("Accounts & Sync")));
        let (path, window) = split_target("/shot").unwrap();
        assert_eq!((path.as_str(), window), ("/shot", None));
        let reply = split_target("/tree?window=").unwrap_err();
        assert_eq!(code(&reply), (400, "bad_request".into()));
    }

    #[test]
    fn a_wait_for_a_window_reads_from_its_body() {
        let wait: Wait = serde_json::from_str(r#"{"window": "Accounts", "gone": true, "timeout": 3000}"#).unwrap();
        assert_eq!(wait.window.as_deref(), Some("Accounts"));
        assert!(wait.gone && wait.node.is_none());
    }

    #[test]
    fn closes_a_window_as_an_act_form() {
        assert_eq!(act_step(&json!({ "close_window": {} })).unwrap(), Step::CloseWindow(Default::default()));
        let step = act_step(&json!({ "close_window": { "window": "Accounts" } })).unwrap();
        assert_eq!(step, Step::CloseWindow(crate::steps::CloseWindow { window: Some("Accounts".into()) }));
        let reply = act_step(&json!({ "wait_for_window": "Accounts" })).unwrap_err();
        assert!(String::from_utf8_lossy(&reply.body).contains("POST /wait"));
    }

    #[test]
    fn turns_down_headers_that_go_on_and_on() {
        let raw = format!("GET /info HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD));
        let reply = read_head(&mut BufReader::new(raw.as_bytes())).unwrap_err();
        assert_eq!(reply.status, 431);
    }

    #[test]
    fn binds_the_port_it_is_given_or_says_it_is_in_use() {
        let taken = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        assert_eq!(bind(Some(&port.to_string())).unwrap_err(), format!("port {port} is in use"));
        assert!(bind(Some("http")).is_err());
    }

    #[test]
    fn sends_steps_that_are_not_act_forms_to_their_endpoint() {
        let reply = act_step(&json!({ "until": "send" })).unwrap_err();
        assert_eq!(code(&reply), (400, "bad_request".into()));
        let reply = act_step(&json!({ "shot": "home" })).unwrap_err();
        assert!(String::from_utf8_lossy(&reply.body).contains("GET /shot"));
        let reply = act_step(&json!({ "idle": {} })).unwrap_err();
        assert!(String::from_utf8_lossy(&reply.body).contains("POST /wait"));
    }

    #[test]
    fn a_wait_for_idle_reads_from_its_body() {
        let wait: Wait = serde_json::from_str(r#"{"idle": true, "timeout": 3000}"#).unwrap();
        assert!(wait.idle && wait.node.is_none() && wait.changed.is_none());
        assert_eq!(wait.timeout, Some(3000));
        let wait: Wait = serde_json::from_str(r#"{"changed": 4}"#).unwrap();
        assert!(!wait.idle);
    }

    #[test]
    fn turns_down_selectors_and_forms_it_does_not_do() {
        let reply = act_step(&json!({ "press": { "select": "#send" } })).unwrap_err();
        assert_eq!(code(&reply), (400, "bad_request".into()));
        let reply = act_step(&json!({ "set_text": { "node": "name", "text": "Hi" } })).unwrap_err();
        assert_eq!(code(&reply), (501, "unsupported".into()));
        let reply = act_step(&json!({ "scroll": { "node": "rows", "direction": "down" } })).unwrap_err();
        assert_eq!(code(&reply), (501, "unsupported".into()));
        let reply = act_step(&json!({ "press": { "id": "send", "colour": "red" } })).unwrap_err();
        assert_eq!(code(&reply), (400, "bad_request".into()));
    }

    #[test]
    fn takes_a_press_by_ref() {
        let step = act_step(&json!({ "press": { "ref": 41 } })).unwrap();
        assert_eq!(step, Step::Press(Target::Ref(41)));
    }

    #[test]
    fn says_which_code_a_problem_is() {
        let id = Target::Id("send".into());
        let cases = [
            ("no node is \"send\"", Some(&id), "no_node"),
            ("no node is ref 4", Some(&Target::Ref(4)), "stale"),
            ("2 nodes are \"row\": a, b; add a role, label or id", Some(&id), "ambiguous"),
            (
                "the node went stale: Button \"Send\" at 1,2 is out of the window's view; scroll to it first",
                None,
                "out_of_view",
            ),
            ("Button \"Send\" can't take press; a click on it may work", None, "no_action"),
            ("Button \"Send\" didn't take the press", None, "failed"),
            ("the window is gone: closed", None, "internal"),
        ];
        for (problem, target, wanted) in cases {
            assert_eq!(code(&failure(problem, target)).1, wanted, "{problem}");
        }
    }

    #[test]
    fn does_every_act_form_a_steps_file_has() {
        let steps =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/hello.actions.json")).unwrap();
        for step in crate::steps::parse(&steps).unwrap() {
            if let Some(form) = step.act_form() {
                assert!(ACTS.contains(&form), "{form}");
            }
        }
    }
}
