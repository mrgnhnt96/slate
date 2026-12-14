//! The server as an editor runs it: LSP messages over stdin and stdout, the
//! app's tree read through a `slate` that prints a fixed one.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: i64,
}

impl Server {
    fn start(slate: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_slate-lsp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut server = Self { child, input, output, next: 1 };
        let options = json!({"slatePath": slate, "connection": "phone"});
        server.request("initialize", json!({"capabilities": {}, "initializationOptions": options}));
        server.notify("initialized", json!({}));
        server
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        write!(self.input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.input.flush().unwrap();
    }

    fn receive(&mut self) -> Value {
        let mut length = 0;
        loop {
            let mut header = String::new();
            self.output.read_line(&mut header).unwrap();
            let header = header.trim();
            if header.is_empty() {
                break;
            }
            if let Some(value) = header.strip_prefix("Content-Length: ") {
                length = value.parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// The response, skipping notifications that come first.
    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let message = self.receive();
            if message["id"] == id {
                return message;
            }
        }
    }

    /// The next notification of `method`.
    fn notified(&mut self, method: &str) -> Value {
        loop {
            let message = self.receive();
            if message["method"] == method {
                return message["params"].clone();
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A `slate` that prints a tree for `slate tree --to phone`.
fn fake_slate(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slate-lsp-stdio-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tree = json!({"nodes": [{
        "role": "Window", "frame": {"x": 0, "y": 0, "width": 800, "height": 600}, "enabled": true, "focused": false,
        "children": [
            {"role": "Button", "id": "send", "label": "Send", "frame": {"x": 0, "y": 0, "width": 60, "height": 40},
             "enabled": true, "focused": false},
            {"role": "Row", "label": "a", "frame": {"x": 0, "y": 40, "width": 60, "height": 40}, "enabled": true, "focused": false},
            {"role": "Row", "label": "b", "frame": {"x": 0, "y": 80, "width": 60, "height": 40}, "enabled": true, "focused": false}
        ]
    }]});
    let script = format!(
        "#!/bin/sh\n[ \"$1 $2 $3\" = \"tree --to phone\" ] || {{ echo \"slate: unexpected $*\" >&2; exit 2; }}\ncat <<'EOF'\n{tree}\nEOF\n"
    );
    let path = dir.join("slate");
    std::fs::write(&path, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

const URI: &str = "file:///work/mail.slate";
const FILE: &str =
    "alias go = button \"Send\"\n\ntest \"sends\" {\n  tap go\n  expect count(row) == 2\n  flap #send\n}\n";

#[test]
fn an_editor_gets_problems_hover_definitions_and_an_outline() {
    let slate = fake_slate("editor");
    let mut server = Server::start(slate.to_str().unwrap());
    let document = json!({"uri": URI, "languageId": "slate", "version": 1, "text": FILE});
    server.notify("textDocument/didOpen", json!({"textDocument": document}));
    let problems = server.notified("textDocument/publishDiagnostics");
    assert_eq!(problems["uri"], URI);
    let problems = problems["diagnostics"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0]["range"]["start"], json!({"line": 5, "character": 2}));

    let at = |line: u32, character: u32| json!({"textDocument": {"uri": URI}, "position": {"line": line, "character": character}});
    let hover = server.request("textDocument/hover", at(4, 17));
    let said = hover["result"]["contents"]["value"].as_str().unwrap();
    assert!(said.contains("**2 nodes** match in `phone`"), "{said}");
    assert_eq!(hover["result"]["range"]["start"], json!({"line": 4, "character": 15}));

    let definition = server.request("textDocument/definition", at(3, 7));
    assert_eq!(definition["result"]["range"]["start"], json!({"line": 0, "character": 6}));

    let outline = server.request("textDocument/documentSymbol", json!({"textDocument": {"uri": URI}}));
    let names: Vec<&str> =
        outline["result"].as_array().unwrap().iter().map(|symbol| symbol["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["go", "sends"]);

    let completion = server.request("textDocument/completion", at(3, 2));
    let labels: Vec<&str> =
        completion["result"].as_array().unwrap().iter().map(|item| item["label"].as_str().unwrap()).collect();
    assert!(labels.contains(&"tap") && labels.contains(&"wait for"), "{labels:?}");

    let shutdown = server.request("shutdown", Value::Null);
    assert_eq!(shutdown["result"], Value::Null);
    server.notify("exit", Value::Null);
    let status = server.child.wait().unwrap();
    assert!(status.success());
}

#[test]
fn a_tree_view_gets_the_tree_and_selectors_for_a_node() {
    let slate = fake_slate("tree");
    let mut server = Server::start(slate.to_str().unwrap());
    let tree = server.request("slate/tree", json!({}));
    let result = &tree["result"];
    assert_eq!(result["connection"], "phone");
    assert_eq!(result["tree"]["nodes"][0]["children"][0]["id"], "send");
    let generation = result["generation"].clone();

    let ranked = server.request("slate/selectors", json!({"generation": generation, "path": [0, 2]}));
    let first = &ranked["result"][0];
    assert_eq!(first["selector"], "row \"b\"");
    assert_eq!(first["matches"], 1);

    let stale = server.request("slate/selectors", json!({"generation": 99, "path": [0, 2]}));
    assert!(stale["error"]["message"].as_str().unwrap().contains("read it again"), "{stale}");
}

#[test]
fn an_app_out_of_reach_is_said_not_failed() {
    let mut server = Server::start("/nonexistent/slate");
    let tree = server.request("slate/tree", json!({}));
    assert!(tree["result"]["problem"].as_str().unwrap().contains("slate.path"), "{tree}");
}
