//! What an app's built-in server and the `slate` command send each other
//! over HTTP, as `docs/protocol.md` specifies: the launch variables, the
//! answers to `GET /info` and `GET /tree`, and the error body. No GPUI in
//! here, so the command, the GPUI server and tests share it.

use serde::{Deserialize, Serialize};

use crate::tree::{Node, Tree};

/// The protocol version this crate speaks, `protocol` in [`Info`].
pub const PROTOCOL: u32 = 1;

/// `SLATE_TOKEN=<token>`: the token every request must carry, read at launch.
pub const ENV_TOKEN: &str = "SLATE_TOKEN";
/// `SLATE_PORT=<port>`: the loopback port an iOS or macOS server binds.
pub const ENV_PORT: &str = "SLATE_PORT";

/// The first port a server without `SLATE_PORT` tries.
pub const FIRST_PORT: u16 = 7528;
/// The last port a server without `SLATE_PORT` tries.
pub const LAST_PORT: u16 = 7537;

/// The header on a `GET /shot` answer that gives the pixels per point.
pub const SCALE_HEADER: &str = "Slate-Scale";

/// The Android abstract socket a package's server listens on:
/// `slate_com.example.app`, without the `@`.
pub fn android_socket(package: &str) -> String {
    format!("slate_{package}")
}

/// Whether a token is one a server takes: 32 to 256 letters, digits, `-` or
/// `_`.
pub fn token_is_valid(token: &str) -> bool {
    (32..=256).contains(&token.len()) && token.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// The answer to `GET /info`: which app answered and what its server does.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Info {
    pub protocol: u32,
    /// The package or crate and its version: `slate_flutter 0.1.0`.
    pub server: String,
    /// `flutter` or `gpui`.
    pub kit: String,
    /// `android`, `ios` or `macos`.
    pub platform: String,
    pub app: App,
    pub pid: u32,
    /// `debug`, `profile` or `release`.
    pub mode: String,
    pub window: Window,
    /// The `POST /act` forms the server does, by their key. `scroll` is the
    /// wheel turn at a point and `scroll_node` the node form.
    #[serde(default)]
    pub act: Vec<String>,
    /// Whether the server says when the app is idle: it answers `GET /idle`
    /// and `POST /wait` with `idle`. False from a server older than that.
    #[serde(default)]
    pub idle: bool,
    /// Whether the server names windows: every request takes
    /// `?window=<title or id>`, `GET /tree` lists the app's windows, and it
    /// does `close_window` and `POST /wait` with `window`. False from a
    /// server that drives one window only.
    #[serde(default)]
    pub windows: bool,
    /// Whether the server draws `slate pick` and `slate record`'s overlay:
    /// it answers `GET /overlay` and `POST /overlay`. False from a server
    /// older than that, and from a GPUI app, whose overlay is a window.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overlay: bool,
    /// What the app took of its time and look (`docs/time-and-look.md`);
    /// none from a server older than that, which takes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<crate::look::Report>,
}

impl Info {
    /// Whether the server does an act form, by its key in [`Info::act`].
    pub fn does(&self, form: &str) -> bool {
        self.act.iter().any(|can| can == form)
    }

    /// How the app reads in messages: `Example (com.example.app) 1.2.0, flutter
    /// on ios, release`.
    pub fn describe(&self) -> String {
        let app = format!("{} ({})", self.app.name, self.app.id);
        let app = if self.app.version.is_empty() { app } else { format!("{app} {}", self.app.version) };
        format!("{app}, {} on {}, {}", self.kit, self.platform, self.mode)
    }
}

/// The app that answered, in [`Info`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct App {
    /// The bundle id or package name.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub build: String,
}

/// The window's size in points and its pixels per point, and where its
/// top left is on the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Window {
    /// Points from the screen's left edge to the view the frames are in. A
    /// tap by the OS lands at `(x + frame x) * scale` device pixels. 0 when
    /// the server doesn't say, as a phone app's view usually starts there.
    #[serde(default)]
    pub x: f32,
    /// Points from the screen's top edge to the view, as `x`.
    #[serde(default)]
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
}

impl Window {
    /// A point in the window, in points, as device pixels on the screen.
    pub fn to_screen(&self, x: f32, y: f32) -> (f32, f32) {
        ((self.x + x) * self.scale, (self.y + y) * self.scale)
    }
}

/// The answer to `GET /tree`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TreeAnswer {
    /// Goes up by at least one whenever the tree changes.
    pub rev: u64,
    pub window: Window,
    pub nodes: Vec<Node>,
    /// The app's open windows, from a server that names them
    /// ([`Info::windows`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<OpenWindow>,
}

/// One of the app's open windows, in [`TreeAnswer::windows`]. A request
/// names it by its title or its id: `?window=Accounts`, `?window=2`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OpenWindow {
    /// The app's own id for it, as long as it's open.
    pub id: u64,
    pub title: String,
    /// Whether it's the window a request without `window` reads and drives.
    #[serde(default)]
    pub main: bool,
    /// Its content size in points.
    pub width: f32,
    pub height: f32,
}

/// The query parameter that names a window: `GET /tree?window=Accounts`.
pub const WINDOW_PARAM: &str = "window";

/// `?window=<name>` for a request, its name percent-encoded.
pub fn window_query(name: &str) -> String {
    let mut query = format!("?{WINDOW_PARAM}=");
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            query.push(char::from(byte));
        } else {
            query.push_str(&format!("%{byte:02X}"));
        }
    }
    query
}

/// The window a request's query names, decoded: `window=My%20Window` is
/// `My Window`. None when it names none; an error when it can't be read.
pub fn query_window(query: &str) -> Result<Option<String>, String> {
    let mut named = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key != WINDOW_PARAM {
            continue;
        }
        if named.is_some() {
            return Err(format!("the query names a window twice: {query}"));
        }
        let mut bytes = Vec::with_capacity(value.len());
        let mut rest = value.bytes();
        while let Some(byte) = rest.next() {
            bytes.push(match byte {
                b'+' => b' ',
                b'%' => {
                    let hex = [rest.next(), rest.next()];
                    let [Some(high), Some(low)] = hex else {
                        return Err(format!("{value:?} has a % without two hex digits after it"));
                    };
                    let digits =
                        std::str::from_utf8(&[high, low]).ok().and_then(|hex| u8::from_str_radix(hex, 16).ok());
                    digits.ok_or_else(|| format!("{value:?} has a % without two hex digits after it"))?
                }
                byte => byte,
            });
        }
        let name = String::from_utf8(bytes).map_err(|_| format!("{value:?} isn't UTF-8 once decoded"))?;
        if name.trim().is_empty() {
            return Err("window= needs a window's title or id".into());
        }
        named = Some(name);
    }
    Ok(named)
}

impl TreeAnswer {
    /// The nodes as a [`Tree`], the way a `tree` step saves it.
    pub fn tree(&self) -> Tree {
        Tree { nodes: self.nodes.clone() }
    }
}

/// The answer to `GET /idle`: whether the app has settled, and if not,
/// what it's still doing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IdleAnswer {
    /// True when `busy` is empty.
    pub idle: bool,
    pub busy: Vec<Busy>,
}

/// One thing that keeps the app from being idle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Busy {
    /// What kind of thing it is, for programs: [`Busy::FRAME`],
    /// [`Busy::ANIMATION`], [`Busy::NODE`] or [`Busy::LOADING`]. A newer
    /// server may give others.
    pub kind: String,
    /// What it is, for people: `an animation is running`.
    pub message: String,
}

impl Busy {
    /// A frame is waiting to be drawn.
    pub const FRAME: &str = "frame";
    /// The app asks for frame after frame.
    pub const ANIMATION: &str = "animation";
    /// A node in the tree is marked busy.
    pub const NODE: &str = "node";
    /// The app marked something it's loading.
    pub const LOADING: &str = "loading";

    pub fn new(kind: &str, message: impl Into<String>) -> Self {
        Self { kind: kind.into(), message: message.into() }
    }
}

/// What's still busy, joined for a message: `an animation is running; the
/// app is loading the inbox`.
pub fn describe_busy(busy: &[Busy]) -> String {
    busy.iter().map(|busy| busy.message.as_str()).collect::<Vec<_>>().join("; ")
}

/// The body of every error answer: `{"error": {"code": ..., "message": ...}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

/// `code` is for programs and stays the same across versions; `message` is
/// for people.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorDetail {
    pub code: String,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_info_the_protocol_page_shows() {
        let info: Info = serde_json::from_str(
            r#"{
              "protocol": 1,
              "server": "slate_flutter 0.1.0",
              "kit": "flutter",
              "platform": "ios",
              "app": { "id": "com.example.app", "name": "Example", "version": "1.2.0", "build": "15" },
              "pid": 4182,
              "mode": "release",
              "window": { "width": 393.0, "height": 852.0, "scale": 3.0 },
              "act": ["press", "focus", "type"],
              "later": "a field this client doesn't know"
            }"#,
        )
        .unwrap();
        assert_eq!(info.protocol, PROTOCOL);
        assert_eq!(info.window, Window { x: 0., y: 0., width: 393., height: 852., scale: 3. });
        assert_eq!(Window { x: 0., y: 24., ..info.window }.to_screen(10., 20.), (30., 132.));
        assert!(info.does("press") && !info.does("key"));
        assert!(!info.idle, "a server that doesn't say reads as not telling idle");
        assert_eq!(info.describe(), "Example (com.example.app) 1.2.0, flutter on ios, release");
        let mut unversioned = info.clone();
        unversioned.app.version.clear();
        assert_eq!(unversioned.describe(), "Example (com.example.app), flutter on ios, release");
    }

    #[test]
    fn reads_a_tree_with_refs_and_flutter_nodes_without_a_mac_role() {
        let answer: TreeAnswer = serde_json::from_str(
            r#"{
              "rev": 12,
              "window": { "width": 393.0, "height": 852.0, "scale": 3.0 },
              "nodes": [{
                "ref": 1, "role": "GenericContainer",
                "frame": { "x": 0.0, "y": 0.0, "width": 393.0, "height": 852.0 },
                "enabled": true, "focused": false,
                "children": [{
                  "ref": 41, "role": "Button", "id": "send", "label": "Send", "hint": "Sends it",
                  "frame": { "x": 10.0, "y": 20.0, "width": 100.0, "height": 40.0 },
                  "enabled": true, "focused": false, "actions": ["press", "focus"]
                }]
              }]
            }"#,
        )
        .unwrap();
        let send = &answer.nodes[0].children[0];
        assert_eq!((send.node_ref, send.hint.as_deref(), send.mac_role.as_str()), (Some(41), Some("Sends it"), ""));
        let saved = serde_json::to_value(answer.tree()).unwrap();
        assert_eq!(saved["nodes"][0]["children"][0]["ref"], 41);
        assert!(saved["nodes"][0].get("mac_role").is_none(), "an empty mac_role isn't written");
    }

    #[test]
    fn reads_an_idle_answer() {
        let answer: IdleAnswer = serde_json::from_str(
            r#"{"idle": false, "busy": [
              {"kind": "animation", "message": "an animation is running"},
              {"kind": "later", "message": "a kind this client doesn't know"}
            ]}"#,
        )
        .unwrap();
        assert!(!answer.idle);
        assert_eq!(answer.busy[0], Busy::new(Busy::ANIMATION, "an animation is running"));
        assert_eq!(describe_busy(&answer.busy), "an animation is running; a kind this client doesn't know");
    }

    #[test]
    fn tokens_are_32_to_256_safe_characters() {
        assert!(token_is_valid(&"a".repeat(32)));
        assert!(token_is_valid(&format!("{}-_9", "Z".repeat(30))));
        assert!(!token_is_valid(&"a".repeat(31)));
        assert!(!token_is_valid(&"a".repeat(257)));
        assert!(!token_is_valid(&format!("{} ", "a".repeat(40))));
    }

    #[test]
    fn a_window_name_goes_into_the_query_and_back() {
        for name in ["Accounts", "My Window", "100% done & more", "Überblick", "2"] {
            let query = window_query(name);
            assert!(query.chars().all(|c| c.is_ascii_graphic()), "{query}");
            assert_eq!(query_window(&query[1..]).unwrap().as_deref(), Some(name));
        }
        assert_eq!(window_query("My Window"), "?window=My%20Window");
        assert_eq!(query_window("window=My+Window&other=1").unwrap().as_deref(), Some("My Window"));
        assert_eq!(query_window("other=1").unwrap(), None);
        assert_eq!(query_window("").unwrap(), None);
        assert!(query_window("window=").is_err());
        assert!(query_window("window=a%2").is_err());
        assert!(query_window("window=a&window=b").is_err());
    }

    #[test]
    fn a_tree_lists_the_windows_when_the_server_names_them() {
        let answer: TreeAnswer = serde_json::from_str(
            r#"{"rev": 1, "window": {"x": 0, "y": 0, "width": 800, "height": 600, "scale": 2}, "nodes": [],
                "windows": [{"id": 1, "title": "Inbox", "main": true, "width": 800, "height": 600},
                            {"id": 2, "title": "Accounts", "width": 400, "height": 300}]}"#,
        )
        .unwrap();
        assert_eq!(answer.windows.len(), 2);
        assert!(answer.windows[0].main && !answer.windows[1].main);
        assert_eq!(answer.windows[1].title, "Accounts");
        let older: TreeAnswer = serde_json::from_str(
            r#"{"rev": 1, "window": {"x": 0, "y": 0, "width": 8, "height": 6, "scale": 1}, "nodes": []}"#,
        )
        .unwrap();
        assert!(older.windows.is_empty());
        assert!(serde_json::to_value(&older).unwrap().get("windows").is_none());
    }
}
