//! Fetching against servers on loopback: plain HTTP, and https with a test
//! certificate. Nothing here reaches the internet.

use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::*;

/// What the test server serves, and what it was asked.
#[derive(Default)]
pub(crate) struct Served {
    body: Mutex<Vec<u8>>,
    /// The ETag it gives, quoted as sent.
    etag: Mutex<Option<String>>,
    /// A `Content-MD5` it gives, base64.
    content_md5: Mutex<Option<String>>,
    /// A status in place of 200.
    status: Mutex<Option<u16>>,
    /// Closes each connection without a reply, as a server that's gone.
    pub(crate) down: AtomicBool,
    gets: AtomicUsize,
    heads: AtomicUsize,
}

impl Served {
    pub(crate) fn set(&self, body: &[u8], etag: Option<&str>) {
        *self.body.lock().unwrap() = body.to_vec();
        *self.etag.lock().unwrap() = etag.map(|etag| format!("\"{etag}\""));
    }

    pub(crate) fn gets(&self) -> usize {
        self.gets.load(Ordering::SeqCst)
    }

    fn heads(&self) -> usize {
        self.heads.load(Ordering::SeqCst)
    }
}

fn serve_one(mut stream: impl Read + Write, served: &Served) {
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header.trim_end().is_empty() {
            break;
        }
    }
    if served.down.load(Ordering::SeqCst) {
        return;
    }
    let head = line.starts_with("HEAD ");
    if head { &served.heads } else { &served.gets }.fetch_add(1, Ordering::SeqCst);
    let body = served.body.lock().unwrap().clone();
    let status = served.status.lock().unwrap().unwrap_or(200);
    let mut reply = format!("HTTP/1.1 {status} Whatever\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
    if let Some(etag) = &*served.etag.lock().unwrap() {
        reply.push_str(&format!("ETag: {etag}\r\n"));
    }
    if let Some(md5) = &*served.content_md5.lock().unwrap() {
        reply.push_str(&format!("Content-MD5: {md5}\r\n"));
    }
    reply.push_str("\r\n");
    let _ = stream.write_all(reply.as_bytes());
    if !head {
        let _ = stream.write_all(&body);
    }
    let _ = stream.flush();
}

/// A plain HTTP server on loopback; its base URL and what it serves.
pub(crate) fn server() -> (String, Arc<Served>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = Arc::new(Served::default());
    let serving = served.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let served = serving.clone();
            std::thread::spawn(move || serve_one(stream, &served));
        }
    });
    (format!("http://127.0.0.1:{port}"), served)
}

fn cache() -> (tempfile::TempDir, Cache) {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::at(dir.path().join("builds"));
    (dir, cache)
}

fn sha256(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

fn md5_hex(bytes: &[u8]) -> String {
    hex(&md5::Md5::digest(bytes))
}

/// The files in the build's folder, the sidecar and any `.part` too.
fn files_beside(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_build_is_downloaded_into_the_cache_by_its_name_with_a_sidecar() {
    let (base, served) = server();
    served.set(b"apk bytes", Some("v1"));
    let (_dir, cache) = cache();
    let url = format!("{base}/builds/app-release.apk?token=1");

    let fetched = cache.fetch(&url, None).unwrap();

    assert_eq!(fetched.warning, None);
    assert_eq!(fetched.path.file_name().unwrap(), "app-release.apk", "the URL's file name, its query left off");
    assert_eq!(std::fs::read(&fetched.path).unwrap(), b"apk bytes");
    assert_eq!(files_beside(&fetched.path), [".fetched.json", "app-release.apk"], "no .part left");
    let sidecar = read_sidecar(fetched.path.parent().unwrap()).unwrap();
    assert_eq!(
        sidecar,
        Sidecar { url, etag: Some("\"v1\"".into()), size: Some(9), last_modified: None, sha256: sha256(b"apk bytes") }
    );
}

#[test]
fn an_unchanged_build_is_used_again_after_one_head() {
    let (base, served) = server();
    served.set(b"same", Some("v1"));
    let (_dir, cache) = cache();
    let url = format!("{base}/app.apk");
    let first = cache.fetch(&url, None).unwrap();

    let again = cache.fetch(&url, None).unwrap();

    assert_eq!(again, first);
    assert_eq!((served.gets(), served.heads()), (1, 1), "one download, then only a HEAD");
}

#[test]
fn a_changed_etag_or_size_downloads_it_again() {
    let (base, served) = server();
    served.set(b"one", Some("v1"));
    let (_dir, cache) = cache();
    let url = format!("{base}/app.apk");
    cache.fetch(&url, None).unwrap();

    served.set(b"two", Some("v2"));
    let fetched = cache.fetch(&url, None).unwrap();
    assert_eq!(std::fs::read(&fetched.path).unwrap(), b"two");

    served.set(b"three", Some("v2"));
    let fetched = cache.fetch(&url, None).unwrap();
    assert_eq!(std::fs::read(&fetched.path).unwrap(), b"three", "same ETag, another size");
    assert_eq!(served.gets(), 3);
}

#[test]
fn a_server_that_says_neither_etag_nor_date_is_asked_each_time() {
    let (base, served) = server();
    served.set(b"plain", None);
    let (_dir, cache) = cache();
    let url = format!("{base}/app.apk");
    cache.fetch(&url, None).unwrap();
    cache.fetch(&url, None).unwrap();
    assert_eq!(served.gets(), 2, "nothing tells the cached copy is the server's");
}

#[test]
fn a_changed_cached_file_is_downloaded_again() {
    let (base, served) = server();
    served.set(b"good", Some("v1"));
    let (_dir, cache) = cache();
    let url = format!("{base}/app.apk");
    let fetched = cache.fetch(&url, None).unwrap();
    std::fs::write(&fetched.path, b"bad!").unwrap();

    cache.fetch(&url, None).unwrap();

    assert_eq!(std::fs::read(&fetched.path).unwrap(), b"good");
    assert_eq!(served.gets(), 2);
}

#[test]
fn offline_the_cached_copy_is_used_with_a_warning() {
    let (base, served) = server();
    served.set(b"cached", Some("v1"));
    let (_dir, cache) = cache();
    let url = format!("{base}/app.apk");
    let first = cache.fetch(&url, None).unwrap();

    served.down.store(true, Ordering::SeqCst);
    let fetched = cache.fetch(&url, None).unwrap();

    assert_eq!(fetched.path, first.path);
    let warning = fetched.warning.unwrap();
    assert!(warning.starts_with(&format!("couldn't reach {url} (")), "{warning}");
    assert!(warning.ends_with(&format!("using the cached copy {}", first.path.display())), "{warning}");
}

#[test]
fn a_server_error_counts_as_unreachable() {
    let (base, served) = server();
    served.set(b"cached", Some("v1"));
    let (_dir, cache) = cache();
    let url = format!("{base}/app.apk");
    cache.fetch(&url, None).unwrap();

    *served.status.lock().unwrap() = Some(503);
    let fetched = cache.fetch(&url, None).unwrap();

    assert!(fetched.warning.unwrap().contains("the server answered 503"));
}

#[test]
fn offline_with_no_cached_copy_or_a_changed_one_fails() {
    let (base, served) = server();
    served.set(b"cached", Some("v1"));
    served.down.store(true, Ordering::SeqCst);
    let (_dir, cache) = cache();
    let url = format!("{base}/app.apk");

    let Err(Problem::Unreachable(why)) = cache.fetch(&url, None) else { panic!("fetched with no server") };
    assert!(why.ends_with("and there's no cached copy"), "{why}");

    served.down.store(false, Ordering::SeqCst);
    let fetched = cache.fetch(&url, None).unwrap();
    std::fs::write(&fetched.path, b"changed").unwrap();
    served.down.store(true, Ordering::SeqCst);
    let Err(Problem::Unreachable(why)) = cache.fetch(&url, None) else { panic!("used a changed copy") };
    assert!(why.ends_with("no longer matches its SHA-256"), "{why}");
}

#[test]
fn a_refusal_is_said_and_not_covered_by_the_cache() {
    let (base, served) = server();
    served.set(b"x", Some("v1"));
    *served.status.lock().unwrap() = Some(404);
    let (_dir, cache) = cache();

    let Err(Problem::Refused(why)) = cache.fetch(&format!("{base}/gone.apk"), None) else { panic!() };

    assert!(why.ends_with("the server answered 404"), "{why}");
}

#[test]
fn a_pinned_build_must_match_and_is_then_used_with_no_request() {
    let (base, served) = server();
    served.set(b"pinned", Some("v1"));
    let (_dir, cache) = cache();
    let url = format!("{base}/app.ipa");
    let pin = sha256(b"pinned");

    let fetched = cache.fetch(&url, Some(&pin.to_uppercase())).unwrap();
    assert_eq!(std::fs::read(&fetched.path).unwrap(), b"pinned");

    served.down.store(true, Ordering::SeqCst);
    let again = cache.fetch(&format!("{url}#sha256={pin}"), None).unwrap();
    assert_eq!(again, fetched, "the pin in the URL, and no warning: nothing was asked");
    assert_eq!((served.gets(), served.heads()), (1, 0));
}

#[test]
fn a_build_that_doesnt_match_its_pin_is_refused_and_not_kept() {
    let (base, served) = server();
    served.set(b"tampered", Some("v1"));
    let (_dir, cache) = cache();
    let pin = sha256(b"the real one");

    let Err(Problem::Refused(why)) = cache.fetch(&format!("{base}/app.apk"), Some(&pin)) else { panic!() };

    assert!(why.contains(&format!("its SHA-256 is {}, not the {pin} it's pinned to", sha256(b"tampered"))), "{why}");
    let folder = cache.dir.join(key(&format!("{base}/app.apk")));
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0, "no build, sidecar or .part");
}

#[test]
fn a_new_pin_downloads_again_and_offline_the_old_copy_doesnt_do() {
    let (base, served) = server();
    served.set(b"old", Some("v1"));
    let (_dir, cache) = cache();
    let url = format!("{base}/app.apk");
    cache.fetch(&url, None).unwrap();

    served.down.store(true, Ordering::SeqCst);
    let Err(Problem::Unreachable(_)) = cache.fetch(&url, Some(&sha256(b"new"))) else { panic!("used the old copy") };

    served.down.store(false, Ordering::SeqCst);
    served.set(b"new", Some("v1"));
    let fetched = cache.fetch(&url, Some(&sha256(b"new"))).unwrap();
    assert_eq!(
        std::fs::read(&fetched.path).unwrap(),
        b"new",
        "the pin rules out the copy, though the ETag is the same"
    );
}

#[test]
fn the_servers_md5_is_checked() {
    let (base, served) = server();
    let (_dir, cache) = cache();
    let wrong = base64::engine::general_purpose::STANDARD.encode(md5::Md5::digest(b"other"));

    served.set(b"body", None);
    *served.content_md5.lock().unwrap() = Some(wrong);
    let Err(Problem::Refused(why)) = cache.fetch(&format!("{base}/a.apk"), None) else { panic!("Content-MD5") };
    assert!(why.contains(&format!("its MD5 is {}, and the server said {}", md5_hex(b"body"), md5_hex(b"other"))));

    *served.content_md5.lock().unwrap() = None;
    served.set(b"body", Some(&md5_hex(b"other")));
    let Err(Problem::Refused(_)) = cache.fetch(&format!("{base}/b.apk"), None) else { panic!("an ETag that's an MD5") };

    served.set(b"body", Some(&md5_hex(b"body")));
    cache.fetch(&format!("{base}/c.apk"), None).unwrap();
}

#[test]
fn https_is_fetched_with_the_roots_trusted() {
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
    let served = Arc::new(Served::default());
    served.set(b"over tls", Some("v1"));
    let serving = served.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (config, served) = (config.clone(), serving.clone());
            std::thread::spawn(move || {
                let connection = rustls::ServerConnection::new(config).unwrap();
                serve_one(rustls::StreamOwned::new(connection, stream), &served);
            });
        }
    });
    let (_dir, mut cache) = cache();
    let url = format!("https://127.0.0.1:{port}/Runner.app.zip");

    let Err(Problem::Unreachable(_)) = cache.fetch(&url, None) else { panic!("trusted a certificate it shouldn't") };
    cache.roots = vec![trusted];
    let fetched = cache.fetch(&url, None).unwrap();

    assert_eq!(std::fs::read(&fetched.path).unwrap(), b"over tls");
    assert_eq!(fetched.path.file_name().unwrap(), "Runner.app.zip");
}

#[test]
fn only_https_or_http_on_this_machine_is_fetched() {
    let (_dir, cache) = cache();
    let refused = |url: &str| match cache.fetch(url, None) {
        Err(Problem::Refused(why)) => why,
        other => panic!("{url}: {other:?}"),
    };
    assert!(refused("http://builds.example.com/app.apk").contains("is plain http"));
    assert!(refused("http://localhost.example.com/app.apk").contains("is plain http"));
    assert!(refused("ftp://example.com/app.apk").contains("it starts with https://"));
    assert!(refused("https://example.com/a.apk#sha256=abc").contains("isn't a SHA-256"));
    let both = cache.fetch(&format!("https://example.com/a.apk#sha256={}", "a".repeat(64)), Some(&"b".repeat(64)));
    assert!(matches!(both, Err(Problem::Refused(why)) if why.contains("differ")));
    for url in ["http://localhost:1/a", "http://127.0.0.1/a", "http://[::1]:8/a", "HTTPS://example.com/a"] {
        assert_eq!(check_url(url), Ok(()), "{url}");
    }
}

#[test]
fn a_url_is_told_from_a_path() {
    assert!(is_url("https://example.com/app.apk") && is_url("HTTP://localhost/a") && is_url("http://"));
    assert!(!is_url("build/app.apk") && !is_url("/https/app.apk") && !is_url("https:/x") && !is_url(""));
}

#[test]
fn a_file_name_comes_from_the_urls_path() {
    assert_eq!(file_name("https://x.com/a/b/app-release.apk?sig=1#frag"), "app-release.apk");
    assert_eq!(file_name("https://x.com/My%20App.tar.gz"), "My_App.tar.gz");
    assert_eq!(file_name("https://x.com/r/../evil"), "evil");
    assert_eq!(file_name("https://x.com/.."), "build");
    assert_eq!(file_name("https://x.com/"), "build");
    assert_eq!(file_name("https://x.com"), "build");
    assert_eq!(file_name("https://x.com/a%2Fb"), "a_b", "an escaped slash is no folder");
    assert_eq!(file_name("https://x.com/.fetched.json"), "build", "never the sidecar");
}

#[test]
fn each_url_has_its_own_folder() {
    assert_ne!(key("https://x.com/a.apk"), key("https://x.com/a.apk?v=2"));
    assert_eq!(key("https://x.com/a.apk").len(), 16);
}

#[test]
fn a_program_from_a_url_is_made_executable() {
    use std::os::unix::fs::PermissionsExt;
    let (base, served) = server();
    served.set(b"#!/bin/sh\n", Some("v1"));
    let (_dir, cache) = cache();
    let program = cache.program(&format!("{base}/bin/hello")).unwrap();
    assert!(program.starts_with(&cache.dir.display().to_string()), "{program}");
    assert!(program.ends_with("/hello"), "{program}");
    assert_eq!(std::fs::metadata(&program).unwrap().permissions().mode() & 0o111, 0o111);
    assert_eq!(cache.program("target/debug/hello").unwrap(), "target/debug/hello", "a path is itself");
    assert_eq!(cache.local("build/app.apk").unwrap(), PathBuf::from("build/app.apk"));
}

#[test]
fn a_probe_asks_with_a_head_and_downloads_nothing() {
    let (base, served) = server();
    served.set(b"apk bytes", Some("v1"));
    let (_dir, cache) = cache();
    let url = format!("{base}/app.apk");
    assert_eq!(cache.probe(&url), Ok(None));
    assert_eq!((served.heads(), served.gets()), (1, 0));

    *served.status.lock().unwrap() = Some(405);
    assert_eq!(cache.probe(&url), Ok(None), "a server may only allow GET");
    *served.status.lock().unwrap() = Some(404);
    assert!(matches!(cache.probe(&url), Err(Problem::Refused(why)) if why.contains("404")));

    *served.status.lock().unwrap() = None;
    cache.fetch(&url, None).unwrap();
    served.down.store(true, Ordering::SeqCst);
    assert!(cache.probe(&url).unwrap().unwrap().contains("using the cached copy"), "offline with a copy warns");
}
