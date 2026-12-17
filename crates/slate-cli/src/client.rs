//! The HTTP side of `docs/protocol.md`: one request to an app's built-in
//! server per call, with its token, on the Mac's loopback (a port forward
//! carries it to a phone).

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;
use slate::wire::{ErrorBody, Info, SCALE_HEADER, TreeAnswer};

use crate::touch::Touch;

/// How long a request may take, unless it's a wait with a longer timeout.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// What a `POST /wait` may take beyond its own timeout, for the frame the
/// server draws before its last look and the trip back.
const WAIT_MARGIN: Duration = Duration::from_secs(30);

/// A server that answers on `127.0.0.1:<port>` and takes `token`, and the
/// OS touches for the device it runs on, when its connection has them.
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    base: String,
    token: String,
    touch: Option<Arc<dyn Touch>>,
    /// Whether a `press_at` holds the app's button down, until a `release`:
    /// shared by the client's copies, which all talk to the one app.
    held: Arc<AtomicBool>,
    /// The window every request names, `?window=`; none for the app's main
    /// window.
    window: Option<String>,
}

/// Why a request didn't get the answer it wanted.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// The server answered with an error (`docs/protocol.md#errors`).
    Server { status: u16, code: String, message: String },
    /// Nothing answered, or the answer wasn't one the protocol has.
    Unreachable(String),
}

impl Failure {
    /// The error's `code`, such as `no_node`, when the server sent one.
    pub fn code(&self) -> Option<&str> {
        match self {
            Failure::Server { code, .. } => Some(code),
            Failure::Unreachable(_) => None,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Server { code, message, .. } if message.is_empty() => write!(f, "{code}"),
            Failure::Server { code, message, .. } => write!(f, "{message} ({code})"),
            Failure::Unreachable(why) => write!(f, "{why}"),
        }
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        failure.to_string()
    }
}

/// A PNG from `GET /shot`, in device pixels.
pub struct Png {
    pub bytes: Vec<u8>,
    /// Pixels per point, from the `Slate-Scale` header.
    pub scale: Option<f32>,
}

impl Client {
    pub fn new(port: u16, token: &str) -> Self {
        Self::with_timeout(port, token, REQUEST_TIMEOUT)
    }

    /// A client whose requests give up after `timeout`, `/wait` aside.
    pub fn with_timeout(port: u16, token: &str, timeout: Duration) -> Self {
        let config = ureq::Agent::config_builder()
            // Errors carry a body the protocol defines, read below.
            .http_status_as_error(false)
            // The server is on the loopback: an HTTP_PROXY must not carry the token off it.
            .proxy(None)
            .timeout_global(Some(timeout))
            .build();
        Self {
            agent: config.into(),
            base: format!("http://127.0.0.1:{port}"),
            token: token.to_owned(),
            touch: None,
            held: Arc::default(),
            window: None,
        }
    }

    /// The same client, with the OS's touches for its device.
    pub fn with_touch(self, touch: Arc<dyn Touch>) -> Self {
        Self { touch: Some(touch), ..self }
    }

    /// The same client, its requests on the window with that title or id
    /// (`docs/protocol.md#windows`): its tree, shots, acts and waits.
    pub fn in_window(&self, window: &str) -> Self {
        Self { window: Some(window.to_owned()), ..self.clone() }
    }

    /// The same client, its requests on the app's main window.
    pub fn in_main(&self) -> Self {
        Self { window: None, ..self.clone() }
    }

    /// The window the client's requests name, if they name one.
    pub fn window(&self) -> Option<&str> {
        self.window.as_deref()
    }

    /// The request's URL, naming the client's window.
    fn url(&self, path: &str) -> String {
        match &self.window {
            Some(window) => format!("{}{path}{}", self.base, slate::wire::window_query(window)),
            None => format!("{}{path}", self.base),
        }
    }

    /// The OS's touches for the app's device: a phone connection has them.
    pub fn touch(&self) -> Option<&dyn Touch> {
        self.touch.as_deref()
    }

    /// Whether a `press_at` this client sent holds the button down.
    pub fn held(&self) -> bool {
        self.held.load(Ordering::Relaxed)
    }

    /// Notes that the button is held down, or no longer.
    pub fn hold(&self, held: bool) {
        self.held.store(held, Ordering::Relaxed);
    }

    pub fn info(&self) -> Result<Info, Failure> {
        json(self.get("/info")?)
    }

    pub fn tree(&self) -> Result<TreeAnswer, Failure> {
        json(self.get("/tree")?)
    }

    /// `POST /act` with one act form, such as `{"press": "send"}`.
    pub fn act(&self, body: &Value) -> Result<Value, Failure> {
        json(self.post("/act", body, REQUEST_TIMEOUT)?)
    }

    /// `POST /wait`, given as long as the wait's own `timeout` and a margin.
    pub fn wait(&self, body: &Value) -> Result<Value, Failure> {
        let timeout = body["timeout"].as_u64().unwrap_or(slate::steps::UNTIL_TIMEOUT);
        json(self.post("/wait", body, Duration::from_millis(timeout) + WAIT_MARGIN)?)
    }

    /// `GET /permissions`: `{"permissions": {"camera": {"state": …}, …}}`.
    pub fn permissions(&self) -> Result<Value, Failure> {
        json(self.get("/permissions")?)
    }

    /// `POST /permissions`: the app asks for `body["request"]` and answers
    /// once the prompt is answered, within the body's `timeout` and a margin.
    pub fn request_permission(&self, body: &Value) -> Result<Value, Failure> {
        let timeout = body["timeout"].as_u64().unwrap_or(30_000);
        json(self.post("/permissions", body, Duration::from_millis(timeout) + WAIT_MARGIN)?)
    }

    /// `GET /overlay`: the overlay's mode and the touches and changes since
    /// the last read, which it hands over once.
    pub fn overlay(&self) -> Result<Value, Failure> {
        json(self.get("/overlay")?)
    }

    /// `POST /overlay`: turns the overlay on (`{"mode": "pick"}`) or off, or
    /// changes what it shows (`{"show": {…}}`).
    pub fn set_overlay(&self, body: &Value) -> Result<Value, Failure> {
        json(self.post("/overlay", body, REQUEST_TIMEOUT)?)
    }

    pub fn shot(&self) -> Result<Png, Failure> {
        let mut answer = self.get("/shot")?;
        let scale = answer
            .headers()
            .get(SCALE_HEADER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<f32>().ok())
            .filter(|scale| scale.is_finite() && *scale > 0.);
        let bytes = answer
            .body_mut()
            .with_config()
            .limit(256 * 1024 * 1024)
            .read_to_vec()
            .map_err(|error| Failure::Unreachable(format!("reading the shot: {error}")))?;
        Ok(Png { bytes, scale })
    }

    fn get(&self, path: &str) -> Result<ureq::http::Response<ureq::Body>, Failure> {
        let answer = self
            .agent
            .get(self.url(path))
            .header("Authorization", format!("Bearer {}", self.token))
            .call()
            .map_err(|error| self.unreachable(path, error))?;
        ok(answer)
    }

    fn post(&self, path: &str, body: &Value, timeout: Duration) -> Result<ureq::http::Response<ureq::Body>, Failure> {
        let answer = self
            .agent
            .post(self.url(path))
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Authorization", format!("Bearer {}", self.token))
            .content_type("application/json")
            .send(body.to_string())
            .map_err(|error| self.unreachable(path, error))?;
        ok(answer)
    }

    fn unreachable(&self, path: &str, error: ureq::Error) -> Failure {
        Failure::Unreachable(format!("no answer from {}: {error}", self.url(path)))
    }
}

/// The answer when it's a success, else the error it carries.
fn ok(mut answer: ureq::http::Response<ureq::Body>) -> Result<ureq::http::Response<ureq::Body>, Failure> {
    let status = answer.status().as_u16();
    if (200..300).contains(&status) {
        return Ok(answer);
    }
    let text = answer.body_mut().read_to_string().unwrap_or_default();
    Err(match serde_json::from_str::<ErrorBody>(&text) {
        Ok(body) => Failure::Server { status, code: body.error.code, message: body.error.message },
        Err(_) => Failure::Server { status, code: format!("HTTP {status}"), message: text.trim().to_owned() },
    })
}

fn json<T: serde::de::DeserializeOwned>(mut answer: ureq::http::Response<ureq::Body>) -> Result<T, Failure> {
    let text = answer
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()
        .map_err(|error| Failure::Unreachable(format!("reading the answer: {error}")))?;
    serde_json::from_str(&text)
        .map_err(|error| Failure::Unreachable(format!("the answer isn't what slate expects: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Reply};
    use serde_json::json;

    #[test]
    fn sends_the_token_and_reads_info() {
        let fake = Fake::start(|request| {
            assert_eq!(request.header("authorization"), Some("Bearer tok"));
            assert_eq!(request.header("origin"), None, "slate never sends an Origin");
            assert!(request.header("host").unwrap().starts_with("127.0.0.1:"));
            Reply::json(200, crate::fake::info(&["press"]))
        });
        let info = Client::new(fake.port, "tok").info().unwrap();
        assert_eq!(info.app.id, "com.example.app");
        assert_eq!(fake.requests()[0].line(), "GET /info");
    }

    #[test]
    fn reads_a_chunked_answer() {
        let fake = Fake::start(|_| Reply::json(200, crate::fake::tree()).chunked());
        let tree = Client::new(fake.port, "tok").tree().unwrap();
        assert_eq!(tree.rev, 12);
        assert_eq!(tree.nodes[0].children[0].node_ref, Some(41));
    }

    #[test]
    fn posts_json_and_reads_the_protocols_errors() {
        let fake = Fake::start(|request| {
            assert_eq!(request.header("content-type"), Some("application/json"));
            assert_eq!(request.json(), json!({"press": "archive"}));
            Reply::error(404, "no_node", "no node is \"archive\"")
        });
        let failure = Client::new(fake.port, "tok").act(&json!({"press": "archive"})).unwrap_err();
        assert_eq!(failure.code(), Some("no_node"));
        assert_eq!(failure.to_string(), "no node is \"archive\" (no_node)");
    }

    #[test]
    fn an_answer_without_the_error_body_still_says_its_status() {
        let fake = Fake::start(|_| Reply { status: 502, body: b"bad gateway".to_vec(), ..Reply::default() });
        let failure = Client::new(fake.port, "tok").info().unwrap_err();
        assert_eq!(failure.to_string(), "bad gateway (HTTP 502)");
    }

    #[test]
    fn nothing_listening_is_unreachable() {
        let port = crate::connect::free_port().unwrap();
        let failure = Client::new(port, "tok").info().unwrap_err();
        assert!(matches!(failure, Failure::Unreachable(_)), "{failure:?}");
    }

    #[test]
    fn a_shot_comes_with_its_scale() {
        let fake = Fake::start(|_| Reply {
            status: 200,
            body: vec![1, 2, 3],
            headers: vec![("Content-Type".into(), "image/png".into()), ("Slate-Scale".into(), "3.0".into())],
            ..Reply::default()
        });
        let png = Client::new(fake.port, "tok").shot().unwrap();
        assert_eq!((png.bytes, png.scale), (vec![1, 2, 3], Some(3.)));
    }

    #[test]
    fn a_client_in_a_window_names_it_on_every_request() {
        let fake = Fake::start(|request| match request.method.as_str() {
            "GET" => Reply::json(200, crate::fake::tree()),
            _ => Reply::json(200, json!({})),
        });
        let main = Client::new(fake.port, "tok");
        let accounts = main.in_window("My Accounts");
        assert_eq!((main.window(), accounts.window()), (None, Some("My Accounts")));
        accounts.tree().unwrap();
        accounts.act(&json!({"press": "add"})).unwrap();
        accounts.wait(&json!({"idle": true})).unwrap();
        main.tree().unwrap();
        let lines: Vec<String> = fake.requests().iter().map(|request| request.line()).collect();
        assert_eq!(
            lines,
            [
                "GET /tree?window=My%20Accounts",
                "POST /act?window=My%20Accounts",
                "POST /wait?window=My%20Accounts",
                "GET /tree"
            ]
        );
    }
}
