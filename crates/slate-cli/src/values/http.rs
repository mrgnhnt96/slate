//! A test's `http` requests: sent with ureq, https with rustls and the
//! webpki roots, and the reply as `{ status, headers, body }`.

use std::sync::Arc;
use std::time::Duration;

use slate::test_lang::values::Method;
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};

/// How long a request may take.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
/// How big a reply's body may be.
pub const HTTP_BODY: u64 = 10 << 20;

/// A request, its values worked out.
pub struct Request<'a> {
    pub method: Method,
    pub url: &'a str,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    /// Certificates trusted in place of the webpki roots (a test's own).
    pub roots: &'a [Certificate<'static>],
}

/// What came back: any status, a 404 as much as a 200.
pub struct Reply {
    pub status: u16,
    /// Each header's name in lower case, and its value; a name that came
    /// more than once has its values joined with `, `.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    /// Whether the reply says its body is JSON: `application/json`, or a
    /// type that ends in `+json`.
    pub fn is_json(&self) -> bool {
        self.headers.iter().any(|(name, value)| {
            let kind = value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
            name == "content-type" && (kind == "application/json" || kind.ends_with("+json"))
        })
    }
}

/// Sends `request` and reads the reply. A reply of any status is no error:
/// not reaching the server, a timeout or a body past [`HTTP_BODY`] is.
pub fn send(request: Request) -> Result<Reply, String> {
    let url = request.url;
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(format!("a URL starts with http:// or https://, not {url:?}"));
    }
    let roots = if request.roots.is_empty() {
        RootCerts::WebPki
    } else {
        RootCerts::Specific(Arc::new(request.roots.to_vec()))
    };
    // ring has no post-quantum key exchange, so rustls calls its provider
    // deprecated; aws-lc-rs, which has, is a C build with cmake. TLS 1.2 and
    // 1.3 are as safe with ring.
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(roots)
        .unversioned_rustls_crypto_provider(Arc::new(crypto))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        // The reply to this request, a redirect too: its `location` says where.
        .max_redirects(0)
        .timeout_global(Some(request.timeout))
        .user_agent("slate")
        .tls_config(tls)
        .build()
        .into();
    let mut builder = ureq::http::Request::builder().method(request.method.name()).uri(url);
    for (name, value) in &request.headers {
        if value.contains(['\r', '\n']) {
            return Err(format!("header {name} has a line break in it"));
        }
        builder = builder.header(name.as_str(), value.as_str());
    }
    let wrong = |error: ureq::http::Error| format!("{error}");
    let sent = match request.body {
        Some(body) => agent.run(builder.body(body).map_err(wrong)?),
        None => agent.run(builder.body(()).map_err(wrong)?),
    };
    let mut reply = sent.map_err(|error| failed(error, request.timeout))?;
    let mut headers: Vec<(String, String)> = Vec::new();
    for (name, value) in reply.headers() {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        match headers.iter_mut().find(|(known, _)| known == name.as_str()) {
            Some((_, known)) => {
                known.push_str(", ");
                known.push_str(&value);
            }
            None => headers.push((name.as_str().to_owned(), value)),
        }
    }
    let status = reply.status().as_u16();
    let body = reply.body_mut().with_config().limit(HTTP_BODY).read_to_vec().map_err(|error| match error {
        ureq::Error::BodyExceedsLimit(_) => format!("its reply is over {} MiB", HTTP_BODY >> 20),
        error => failed(error, request.timeout),
    })?;
    Ok(Reply { status, headers, body })
}

/// Why a request got no reply, said plainly.
fn failed(error: ureq::Error, timeout: Duration) -> String {
    match error {
        ureq::Error::Timeout(_) => format!("no reply within {}", super::clock::span(timeout.as_millis() as i64)),
        ureq::Error::HostNotFound => "its host wasn't found".to_owned(),
        ureq::Error::ConnectionFailed => "it couldn't connect".to_owned(),
        ureq::Error::Io(error) => format!("it couldn't connect: {error}"),
        error => error.to_string(),
    }
}

/// Whether a header's, a field's or a query's name says its value is a
/// secret: `Authorization`, `Cookie`, `X-Api-Key`, `access_token`,
/// `password`, ...
pub fn secret_name(name: &str) -> bool {
    let name: String = name.chars().filter(|c| !matches!(c, '-' | '_')).flat_map(char::to_lowercase).collect();
    [
        "authorization",
        "cookie",
        "token",
        "secret",
        "password",
        "passwd",
        "apikey",
        "session",
        "credential",
        "privatekey",
    ]
    .iter()
    .any(|word| name.contains(word))
        || name.ends_with("auth")
}

/// The secrets in a value under a secret name: all of it, its last word
/// (`Bearer abc` has `abc`), and a cookie's values (`sid=abc; Path=/` has
/// `abc`).
pub fn secret_parts(name: &str, value: &str) -> Vec<String> {
    let mut parts = vec![value.to_owned()];
    if let Some(last) = value.split_whitespace().last() {
        parts.push(last.to_owned());
    }
    if name.to_ascii_lowercase().contains("cookie") {
        // `set-cookie: sid=abc; Path=/` has one; `cookie: a=1; b=2` each.
        let pairs: Vec<&str> = if name.eq_ignore_ascii_case("set-cookie") {
            value.split(", ").filter_map(|cookie| cookie.split(';').next()).collect()
        } else {
            value.split(';').collect()
        };
        parts.extend(pairs.iter().filter_map(|pair| pair.split_once('=')).map(|(_, value)| value.trim().to_owned()));
    }
    parts
}

/// The secrets a URL has: its password (`https://ann:pw@host`), and the
/// values of query parameters with secret names (`?api_key=…`), each as
/// written and decoded.
pub fn url_secrets(url: &str) -> Vec<String> {
    let mut secrets = Vec::new();
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    if let Some((user, _)) = authority.rsplit_once('@')
        && let Some((_, password)) = user.split_once(':')
    {
        secrets.extend([password.to_owned(), decode(password)]);
    }
    if let Some((_, query)) = url.split_once('?') {
        let query = query.split('#').next().unwrap_or_default();
        for pair in query.split('&') {
            if let Some((name, value)) = pair.split_once('=')
                && secret_name(&decode(name))
            {
                secrets.extend([value.to_owned(), decode(value)]);
            }
        }
    }
    secrets
}

/// Percent-decoded, `+` as a space.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let byte = match bytes[at..] {
            [b'%', high, low, ..] if hex(high).is_some() && hex(low).is_some() => {
                at += 2;
                hex(high).unwrap_or_default() << 4 | hex(low).unwrap_or_default()
            }
            [b'+', ..] => b' ',
            [byte, ..] => byte,
            [] => break,
        };
        out.push(byte);
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encoded: all but letters, digits and `-._~`.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}
