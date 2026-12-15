//! `http` against servers on loopback: plain HTTP, and https with a test
//! certificate. Nothing here reaches the internet.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

use slate::test_lang::{self, Action, Values};
use ureq::tls::Certificate;

use super::*;

/// A request as the server read it.
struct Asked {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

fn read_request(stream: &mut impl Read) -> Option<Asked> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut words = line.split_whitespace();
    let (method, path) = (words.next()?.to_owned(), words.next()?.to_owned());
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    let length = headers.iter().find(|(name, _)| name == "content-length").map_or(0, |(_, n)| n.parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Asked { method, path, headers, body: String::from_utf8(body).unwrap() })
}

/// What the test server answers each path with: a status, headers and body.
fn answer(asked: &Asked) -> (u16, Vec<(&'static str, String)>, String) {
    let json = || ("Content-Type", "application/json".to_owned());
    match asked.path.split('?').next().unwrap_or_default() {
        "/text" => (200, vec![("Content-Type", "text/plain".into())], "hello".into()),
        "/missing" => (404, vec![("Content-Type", "application/problem+json".into())], r#"{"error":"no user"}"#.into()),
        "/login" => (
            200,
            vec![json(), ("Set-Cookie", "sid=cookie-secret-456; Path=/".into())],
            r#"{"token":"tok-secret-123","user":{"name":"Ann"}}"#.into(),
        ),
        "/moved" => (302, vec![("Location", "/text".into())], String::new()),
        "/broken" => (200, vec![json()], "not json".into()),
        "/none" => (204, vec![json()], String::new()),
        "/slow" => {
            std::thread::sleep(Duration::from_secs(2));
            (200, Vec::new(), "late".into())
        }
        _ => {
            let headers = asked.headers.iter().map(|(name, value)| (name.clone(), serde_json::json!(value)));
            let echo = serde_json::json!({
                "method": asked.method,
                "path": asked.path,
                "headers": serde_json::Map::from_iter(headers),
                "body": asked.body,
            });
            (200, vec![json()], echo.to_string())
        }
    }
}

fn serve_one(mut stream: impl Read + Write) {
    let Some(asked) = read_request(&mut stream) else {
        return;
    };
    let (status, headers, body) = answer(&asked);
    let mut reply = format!("HTTP/1.1 {status} Whatever\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
    for (name, value) in headers {
        reply.push_str(&format!("{name}: {value}\r\n"));
    }
    reply.push_str("\r\n");
    reply.push_str(&body);
    let _ = stream.write_all(reply.as_bytes());
    let _ = stream.flush();
}

/// A plain HTTP server on loopback; its base URL.
fn http_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve_one(stream));
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// An https server on loopback with a certificate made for 127.0.0.1; its
/// base URL and the certificate, for the client to trust.
fn https_server() -> (String, Certificate<'static>) {
    let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let trusted = Certificate::from_pem(made.cert.pem().as_bytes()).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(made.signing_key.serialize_der().into());
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(crypto))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let config = config.clone();
            std::thread::spawn(move || {
                let connection = rustls::ServerConnection::new(config).unwrap();
                serve_one(rustls::StreamOwned::new(connection, stream));
            });
        }
    });
    (format!("https://127.0.0.1:{port}"), trusted)
}

/// Plays a test's value lines, `${…}` filled in as the runner fills them,
/// with `roots` trusted; what each said or the problem, masked as the
/// report masks them, and what a `save` would write.
fn play(lines: &str, roots: Vec<Certificate<'static>>) -> Result<Vec<String>, String> {
    let file = test_lang::parse(&format!("test \"t\" {{\n{lines}\n}}\n"))
        .unwrap_or_else(|errors| panic!("{}", errors[0].pointed()));
    let mut scope = Scope::new(7, "t", Path::new("src/main.rs"));
    scope.trust(roots);
    let mut fetch = || Ok(Tree::default());
    let mut said = Vec::new();
    for line in &file.tests[0].lines {
        let eval = match &line.action {
            Action::Value(eval) => eval.clone(),
            Action::Fill(fill) => {
                let mut values = Values::default();
                for hole in &fill.holes {
                    let value = scope.eval(&hole.path, &mut fetch).and_then(|value| value.text());
                    values.add(hole, value.map_err(|problem| problem.message)?);
                }
                let Action::Value(eval) = &*fill.action else { panic!("a value line") };
                values.eval(eval).unwrap()
            }
            _ => continue,
        };
        let shown = match scope.run(&eval.statement, &eval.code, &mut fetch) {
            // A `let` shows its value in full, not cut short as the report has it.
            Ok(_) if let Statement::Let { name, .. } = &eval.statement => {
                format!("{} → {}", eval.code, scope.vars[name].shown())
            }
            Ok(Done::Shown(shown)) => format!("{} → {}", eval.code, shown.unwrap_or_default()),
            Ok(Done::Play(_, shown)) => shown,
            Ok(Done::Save { contents, .. }) => {
                said.push(contents);
                continue;
            }
            Err(problem) => return Err(scope.masked(&problem.message)),
        };
        said.push(scope.masked(&shown));
    }
    Ok(said)
}

fn last(lines: &str) -> String {
    play(lines, Vec::new()).unwrap().pop().unwrap()
}

#[test]
fn gets_json_and_text_and_any_status() {
    let base = http_server();
    let said = play(
        &format!(
            "  let r = http get \"{base}/text\"\n  expect r.status == 200\n  expect r.body == \"hello\"\n  \
             let gone = http get \"{base}/missing\"\n  expect gone.status == 404\n  \
             expect gone.body.error == \"no user\"\n  let moved = http get \"{base}/moved\"\n  \
             expect moved.headers.location == \"/text\"\n  let none = http delete \"{base}/none\"\n  \
             expect none.body == null"
        ),
        Vec::new(),
    )
    .unwrap();
    assert!(said[0].ends_with(r#"→ {status: 200, headers: {content-length: "5", connection: "close", content-type: "text/plain"}, body: "hello"}"#), "{}", said[0]);
}

#[test]
fn sends_headers_and_a_body_with_values_filled_in() {
    let base = http_server();
    let echo = |lines: &str| {
        let said = last(&format!("  let id = \"a b/c\"\n  let user = {{ name: \"Ann\", tags: [1, 2] }}\n{lines}"));
        said.split_once(" → ").unwrap().1.to_owned()
    };
    // Records and lists go as JSON; ${…} in the path is encoded, before it as it is.
    let sent = echo(&format!(
        "  let r = http post \"{base}/users/${{id}}?q=${{id}}\" headers {{ \"X-Who\": \"${{id}}!\", Accept: \"*/*\" }} body user"
    ));
    assert!(sent.contains(r#"method: "POST", path: "/users/a%20b%2Fc?q=a%20b%2Fc""#), "{sent}");
    assert!(sent.contains(r#"x-who: "a b/c!""#) && sent.contains(r#"accept: "*/*""#), "{sent}");
    assert!(sent.contains(r#"content-type: "application/json""#), "{sent}");
    assert!(sent.contains(r#"body: "{\"name\":\"Ann\",\"tags\":[1,2]}""#), "{sent}");
    // Text goes as it is; a content type given stays.
    let sent =
        echo(&format!("  let r = http put \"{base}/x\" body \"plain\" headers {{ \"Content-Type\": \"text/csv\" }}"));
    assert!(sent.contains(r#"content-type: "text/csv""#) && sent.contains(r#"body: "plain""#), "{sent}");
    let sent = echo(&format!("  let r = http patch \"{base}/x\" body \"plain\""));
    assert!(sent.contains(r#"content-type: "text/plain; charset=utf-8""#), "{sent}");
    // The base itself can be a value.
    let sent = echo(&format!("  let base = \"{base}\"\n  let r = http get \"${{base}}/ok\""));
    assert!(sent.contains(r#"path: "/ok""#), "{sent}");
}

#[test]
fn secrets_sent_or_got_stay_out_of_what_is_shown() {
    let base = http_server();
    let said = play(
        &format!(
            "  let login = http post \"{base}/login\" body {{ user: \"ann\", password: \"pass-word-789\" }}\n  \
             let token = login.body.token\n  \
             let me = http get \"{base}/me?api_key=key-secret-000\" headers {{ Authorization: \"Bearer ${{token}}\" }}\n  \
             let cookie = login.headers[\"set-cookie\"]\n  \
             save login to \"login.json\""
        ),
        Vec::new(),
    )
    .unwrap();
    let all = said.join("\n");
    for secret in ["tok-secret-123", "cookie-secret-456", "key-secret-000", "pass-word-789"] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
    assert!(said[0].contains(r#"token: "***""#), "{}", said[0]);
    assert!(said[2].contains(r#"authorization: "***""#) && said[2].contains("api_key=***"), "{}", said[2]);
    // What isn't secret still shows.
    assert!(said[0].contains(r#"user: {name: "Ann"}"#), "{}", said[0]);
    // A saved file is masked too.
    assert!(said[4].contains(r#""token": "***""#), "{}", said[4]);
}

#[test]
fn a_connection_error_or_a_timeout_stops_the_line() {
    let base = http_server();
    // A port nothing listens on.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let refused = play(&format!("  let r = http get \"http://127.0.0.1:{port}/\""), Vec::new()).unwrap_err();
    assert!(refused.starts_with(&format!("http get \"http://127.0.0.1:{port}/\": ")), "{refused}");
    let slow = play(&format!("  let r = http get \"{base}/slow\" timeout 200ms"), Vec::new()).unwrap_err();
    assert!(slow.contains("no reply within 200ms"), "{slow}");
    let broken = play(&format!("  let r = http get \"{base}/broken\""), Vec::new()).unwrap_err();
    assert!(broken.contains("says it's JSON, but it isn't"), "{broken}");
    let line_break =
        play(&format!("  let r = http get \"{base}/\" headers {{ X: \"a\\nb\" }}"), Vec::new()).unwrap_err();
    assert!(line_break.contains("header X has a line break"), "{line_break}");
    let scheme = play("  let u = \"ftp://x\"\n  let r = http get \"${u}\"", Vec::new()).unwrap_err();
    assert!(scheme.contains("starts with http:// or https://"), "{scheme}");
}

#[test]
fn https_works_with_a_trusted_certificate_and_not_without() {
    let (base, trusted) = https_server();
    let said = play(&format!("  let r = http post \"{base}/echo\" body [1]"), vec![trusted]).unwrap();
    assert!(said[0].contains("status: 200") && said[0].contains(r#"body: "[1]""#), "{}", said[0]);
    // The webpki roots don't know a test's own certificate.
    let untrusted = play(&format!("  let r = http get \"{base}/text\""), Vec::new()).unwrap_err();
    assert!(untrusted.to_lowercase().contains("certificate"), "{untrusted}");
}

#[test]
fn secret_names_and_url_secrets() {
    for name in
        ["Authorization", "Cookie", "set-cookie", "X-Api-Key", "access_token", "PASSWORD", "x-auth", "client_secret"]
    {
        assert!(http::secret_name(name), "{name}");
    }
    for name in ["Accept", "Content-Type", "author", "user", "name"] {
        assert!(!http::secret_name(name), "{name}");
    }
    assert_eq!(http::secret_parts("Authorization", "Bearer abc"), ["Bearer abc", "abc"]);
    assert!(http::secret_parts("set-cookie", "sid=abc123; Path=/").contains(&"abc123".to_owned()));
    let found = http::url_secrets("https://ann:p%40ss@host/x?token=a%2Bb&page=2#top");
    assert!(found.contains(&"p@ss".to_owned()) && found.contains(&"a+b".to_owned()), "{found:?}");
    assert!(!found.iter().any(|secret| secret == "2"), "{found:?}");
}

#[test]
fn a_secret_is_masked_before_what_a_line_shows_is_cut_short() {
    let base = http_server();
    // The token starts 4 characters before the cut, so cutting first would
    // leave "tok-" for the mask to miss.
    let pad = "x".repeat(SHOWN - 22);
    let file = test_lang::parse(&format!(
        "test \"t\" {{\n  let login = http post \"{base}/login\" body {{ user: \"ann\" }}\n  \
         let padded = {{ pad: \"{pad}\", token: login.body.token }}\n  log padded\n  expect padded == 1\n}}\n"
    ))
    .unwrap_or_else(|errors| panic!("{}", errors[0].pointed()));
    let mut scope = Scope::new(7, "t", Path::new("src/main.rs"));
    let mut fetch = || Ok(Tree::default());
    let mut said = Vec::new();
    for line in &file.tests[0].lines {
        let Action::Value(eval) = &line.action else { continue };
        // As the runner reports a line: what it shows, or the problem.
        let shown = match scope.run(&eval.statement, &eval.code, &mut fetch) {
            Ok(Done::Shown(shown)) => shown.unwrap_or_default(),
            Ok(_) => unreachable!("only lets, a log and an expect"),
            Err(problem) => format!("{} / {}", problem.message, problem.actual.unwrap_or_default()),
        };
        said.push(scope.masked(&shown));
    }
    for shown in &said[1..] {
        assert!(!shown.contains("tok-"), "{shown}");
        assert!(shown.contains(r#"token: "***""#), "{shown}");
    }
}
