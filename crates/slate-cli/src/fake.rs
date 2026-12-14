//! A stand-in for an app's built-in server, for tests: it answers each
//! request on the loopback with what a closure says and keeps the requests.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// One request the fake server took.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// Names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    /// `POST /act`.
    pub fn line(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

/// What the fake server answers.
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Sent with `Transfer-Encoding: chunked`, as Dart's server does.
    pub chunked: bool,
}

impl Default for Reply {
    fn default() -> Self {
        Self { status: 200, headers: Vec::new(), body: Vec::new(), chunked: false }
    }
}

impl Reply {
    pub fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.to_string().into_bytes(),
            chunked: false,
        }
    }

    pub fn error(status: u16, code: &str, message: &str) -> Self {
        Self::json(status, json!({"error": {"code": code, "message": message}}))
    }

    pub fn chunked(self) -> Self {
        Self { chunked: true, ..self }
    }
}

type Handler = dyn Fn(&Request) -> Reply + Send + Sync;

/// The fake server, listening on `127.0.0.1:<port>` until the test ends.
pub struct Fake {
    pub port: u16,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Fake {
    pub fn start(handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let kept = requests.clone();
        let handler: Arc<Handler> = Arc::new(handler);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let Some(request) = read(&mut stream) else { continue };
                kept.lock().unwrap().push(request.clone());
                let reply = handler(&request);
                let _ = write(&mut stream, &reply);
            }
        });
        Self { port, requests }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    /// The requests as `METHOD /path body`, the body left out when empty.
    pub fn lines(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|request| match request.body.is_empty() {
                true => request.line(),
                false => format!("{} {}", request.line(), String::from_utf8_lossy(&request.body)),
            })
            .collect()
    }
}

fn read(stream: &mut std::net::TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next()?.to_owned(), parts.next()?.to_owned());
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    let length =
        headers.iter().find(|(name, _)| name == "content-length").map_or(0, |(_, value)| value.parse().unwrap_or(0));
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Request { method, path, headers, body })
}

fn write(stream: &mut std::net::TcpStream, reply: &Reply) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {} X\r\nConnection: close\r\n", reply.status);
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if reply.chunked {
        head.push_str("Transfer-Encoding: chunked\r\n\r\n");
        stream.write_all(head.as_bytes())?;
        for chunk in reply.body.chunks(7) {
            stream.write_all(format!("{:x}\r\n", chunk.len()).as_bytes())?;
            stream.write_all(chunk)?;
            stream.write_all(b"\r\n")?;
        }
        stream.write_all(b"0\r\n\r\n")?;
    } else {
        head.push_str(&format!("Content-Length: {}\r\n\r\n", reply.body.len()));
        stream.write_all(head.as_bytes())?;
        stream.write_all(&reply.body)?;
    }
    stream.flush()
}

/// A `GET /info` answer from a server that does the act forms `act`.
pub fn info(act: &[&str]) -> Value {
    json!({
        "protocol": 1,
        "server": "slate_flutter 0.1.0",
        "kit": "flutter",
        "platform": "ios",
        "app": {"id": "com.example.app", "name": "Example", "version": "1.2.0", "build": "15"},
        "pid": 4182,
        "mode": "release",
        "window": {"width": 393.0, "height": 852.0, "scale": 3.0},
        "act": act
    })
}

/// A `GET /tree` answer: a window with a Send button (ref 41) and an inbox
/// list of two rows (refs 51 and 52).
pub fn tree() -> Value {
    let node = |reference: u64, role: &str, id: Option<&str>, label: Option<&str>, y: f32, children: Value| {
        json!({
            "ref": reference, "role": role, "id": id, "label": label,
            "frame": {"x": 10.0, "y": y, "width": 100.0, "height": 40.0},
            "enabled": true, "focused": false, "actions": ["press", "focus"], "children": children
        })
    };
    json!({
        "rev": 12,
        "window": {"width": 393.0, "height": 852.0, "scale": 3.0},
        "nodes": [{
            "ref": 1, "role": "GenericContainer",
            "frame": {"x": 0.0, "y": 0.0, "width": 393.0, "height": 852.0},
            "enabled": true, "focused": false,
            "children": [
                node(41, "Button", Some("send"), Some("Send"), 20., json!([])),
                node(50, "List", Some("inbox"), None, 100., json!([
                    node(51, "ListItem", None, Some("Lunch?"), 100., json!([])),
                    node(52, "ListItem", None, Some("Invoice"), 140., json!([])),
                ])),
            ]
        }]
    })
}

/// A server like slate_flutter's with a list of `rows` rows 40 points
/// tall, 200 points of them in view: it scrolls the list only a page at
/// a time, or `show`s a row, and builds a row past each edge, clipped.
pub fn paged(rows: u32) -> Fake {
    let offset = Mutex::new(0u32);
    let bottom = rows * 40 - 200;
    Fake::start(move |request| {
        let mut offset = offset.lock().unwrap();
        let tree = |offset: u32| {
            let mut actions = Vec::new();
            if offset > 0 {
                actions.push("scroll_up");
            }
            if offset < bottom {
                actions.push("scroll_down");
            }
            let shown = (offset / 40).saturating_sub(1)..((offset + 200) / 40 + 1).min(rows);
            let rows: Vec<Value> = shown
                .map(|row| {
                    let y = 100. + (row * 40) as f32 - offset as f32;
                    json!({
                        "ref": 100 + row, "role": "Label", "id": format!("row-{row}"),
                        "frame": {"x": 0.0, "y": y, "width": 300.0, "height": 40.0},
                        "enabled": true, "focused": false, "actions": ["show"],
                        "clipped": !(100. ..300.).contains(&(y + 20.))
                    })
                })
                .collect();
            json!({
                "rev": offset + 1,
                "window": {"width": 300.0, "height": 400.0, "scale": 1.0},
                "nodes": [{
                    "ref": 1, "role": "GenericContainer",
                    "frame": {"x": 0.0, "y": 0.0, "width": 300.0, "height": 400.0},
                    "enabled": true, "focused": false,
                    "children": [{
                        "ref": 50, "role": "ScrollView", "id": "list",
                        "frame": {"x": 0.0, "y": 100.0, "width": 300.0, "height": 200.0},
                        "enabled": true, "focused": false, "actions": actions, "children": rows
                    }]
                }]
            })
        };
        match request.line().as_str() {
            "GET /info" => Reply::json(200, info(&["press", "scroll_node", "show"])),
            "GET /tree" => Reply::json(200, tree(*offset)),
            "POST /act" => {
                let body = request.json();
                if let Some(row) = body["show"]["ref"].as_u64() {
                    *offset = ((row as u32 - 100) * 40).min(bottom);
                } else {
                    assert_eq!(body["scroll"]["node"], json!({"ref": 50}), "{body}");
                    *offset = match body["scroll"]["direction"].as_str() {
                        Some("down") if *offset < bottom => (*offset + 200).min(bottom),
                        Some("up") if *offset > 0 => offset.saturating_sub(200),
                        _ => return Reply::error(422, "no_action", "List can't scroll that way"),
                    };
                }
                Reply::json(200, json!({}))
            }
            "POST /wait" if request.json()["changed"] == json!(*offset + 1) => {
                Reply::error(408, "timeout", "the tree didn't change")
            }
            "POST /wait" => Reply::json(200, json!({"rev": *offset + 1})),
            _ => Reply::error(404, "no_endpoint", "no"),
        }
    })
}
