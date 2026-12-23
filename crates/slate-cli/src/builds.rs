//! Builds from a URL (`docs/environments.md`, "A build from a URL"): an env's
//! `build`, the `[app]` path and `slate build fetch` take an https URL as
//! well as a file, and slate downloads it into a cache it checks.
//!
//! The cache is `$SLATE_HOME/builds/<key>/<file>`, `<key>` from the URL,
//! with a sidecar `.fetched.json` beside the file: the URL, the server's
//! ETag, size and Last-Modified, and the SHA-256 of the file. A download goes
//! to a `.part` file, is checked, then moved into place, so the cache never
//! has half a build. It's checked against the SHA-256 the caller pins
//! (`--sha256`, or `#sha256=<hex>` at the end of the URL), else the MD5 the
//! server gives (`Content-MD5`, `x-goog-hash`, or an ETag that is one), and
//! its length against `Content-Length`.
//!
//! A cached build is used again when its pinned SHA-256 matches, with no
//! request, or when the server's ETag and size for it are unchanged. When the
//! server can't be reached, a cached copy that still matches its sidecar is
//! used with a warning.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use md5::Digest;
use serde::{Deserialize, Serialize};
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};

/// The sidecar's name, beside the build in its folder.
const SIDECAR: &str = ".fetched.json";
/// How long to wait for the server to take the connection.
const CONNECT: Duration = Duration::from_secs(15);
/// How long to wait for the reply's head.
const REPLY: Duration = Duration::from_secs(60);
/// How long a whole build may take to download.
const BODY: Duration = Duration::from_secs(60 * 60);

/// `slate build fetch`'s arguments.
#[derive(Debug, clap::Args)]
pub struct FetchArgs {
    /// The build's https URL. `#sha256=<hex>` at its end pins it as --sha256 does.
    pub url: String,
    /// The build's SHA-256, in hex: the download must match it, and a cached copy that does is used with no request.
    #[arg(long, value_name = "HEX")]
    pub sha256: Option<String>,
}

/// `slate build fetch`: prints the cached build's path.
pub fn fetch_command(args: &FetchArgs) -> Result<(), Problem> {
    let fetched = Cache::home().map_err(Problem::Refused)?.fetch(&args.url, args.sha256.as_deref())?;
    if let Some(warning) = &fetched.warning {
        eprintln!("slate: warning: {warning}");
    }
    println!("{}", fetched.path.display());
    Ok(())
}

/// Why a build couldn't be fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The server couldn't be reached and there's no cached copy to use.
    Unreachable(String),
    /// Not a URL slate fetches, or what came isn't the build it should be.
    Refused(String),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(why) | Self::Refused(why) => f.write_str(why),
        }
    }
}

impl From<Problem> for crate::report::Exit {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Unreachable(why) => Self::connect(why),
            Problem::Refused(why) => Self::config(why),
        }
    }
}

/// A build in the cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetched {
    pub path: PathBuf,
    /// Said when the server couldn't be reached and the cached copy was used.
    pub warning: Option<String>,
}

/// Whether `text` is a URL rather than a path: it starts with `https://` or
/// `http://`.
pub fn is_url(text: &str) -> bool {
    let lower = text.get(..8).unwrap_or(text).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// `[app] path`, or `slate connect --mac`'s app, as a program to run: a URL
/// is fetched into the cache in `$SLATE_HOME`, and the cached file made
/// executable; a Mac `.app`, or a `.zip`, `.tar.gz` or `.dmg` of one, is the
/// app's executable (`install.rs`).
pub fn program(text: &str) -> Result<String, Problem> {
    let program = if is_url(text) { Cache::home().map_err(Problem::Refused)?.program(text)? } else { text.to_owned() };
    crate::install::mac_program(&program)
}

/// An app whose program is a URL, its program the fetched file: it's
/// launched from the cache.
pub fn fetch_app(app: &mut Option<crate::config::Set<crate::config::AppSettings>>) -> Result<(), Problem> {
    if let Some(app) = app {
        app.value.program = program(&app.value.program)?;
    }
    Ok(())
}

/// What the sidecar keeps of a download.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Sidecar {
    url: String,
    etag: Option<String>,
    size: Option<u64>,
    last_modified: Option<String>,
    /// The file's SHA-256, in hex.
    sha256: String,
}

/// The cache: a folder of builds by URL.
pub struct Cache {
    dir: PathBuf,
    /// Certificates trusted in place of the webpki roots (a test's own).
    roots: Vec<Certificate<'static>>,
}

/// What the server says of a build before or as it sends it.
#[derive(Debug, Default)]
struct Head {
    etag: Option<String>,
    size: Option<u64>,
    last_modified: Option<String>,
    /// The MD5 the server gives for the body, in hex.
    md5: Option<String>,
}

/// A request that got no good reply.
enum Failed {
    /// No reply, or the server's own error (5xx): slate is offline, or the
    /// server is down.
    Unreachable(String),
    /// A reply that refuses (4xx), or the body wasn't what it said.
    Refused(String),
}

impl Cache {
    /// The cache in `$SLATE_HOME/builds`, or `~/.slate/builds`.
    pub fn home() -> Result<Self, String> {
        let home = match std::env::var_os("SLATE_HOME") {
            Some(home) => PathBuf::from(home),
            None => PathBuf::from(std::env::var_os("HOME").ok_or("HOME isn't set")?).join(".slate"),
        };
        Ok(Self::at(home.join("builds")))
    }

    pub fn at(dir: PathBuf) -> Self {
        Self { dir, roots: Vec::new() }
    }

    /// The cache's folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `text` as a local path: a URL is fetched, and its warning said on
    /// stderr; a path is itself.
    pub fn local(&self, text: &str) -> Result<PathBuf, Problem> {
        if !is_url(text) {
            return Ok(PathBuf::from(text));
        }
        let fetched = self.fetch(text, None)?;
        if let Some(warning) = &fetched.warning {
            eprintln!("slate: warning: {warning}");
        }
        Ok(fetched.path)
    }

    /// `text` as a program to run: a URL is fetched, and the cached file made
    /// executable; a path or a name on the PATH is itself.
    pub fn program(&self, text: &str) -> Result<String, Problem> {
        if !is_url(text) {
            return Ok(text.to_owned());
        }
        let path = self.local(text)?;
        if path.is_file() {
            use std::os::unix::fs::PermissionsExt;
            let made =
                |error: std::io::Error| Problem::Refused(format!("making {} executable: {error}", path.display()));
            let mode = std::fs::metadata(&path).map_err(made)?.permissions().mode();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode | 0o755)).map_err(made)?;
        }
        Ok(path.display().to_string())
    }

    /// Fetches `url` into the cache, or finds it there, and gives its path.
    /// `sha256` pins it; so does `#sha256=<hex>` at the URL's end.
    pub fn fetch(&self, url: &str, sha256: Option<&str>) -> Result<Fetched, Problem> {
        let (url, pinned) = split_pin(url)?;
        let pin = match (sha256.map(pin_hex).transpose()?, pinned) {
            (Some(given), Some(in_url)) if given != in_url => {
                return Err(Problem::Refused(format!(
                    "--sha256 {given} and the URL's #sha256={in_url} differ: give one"
                )));
            }
            (given, in_url) => given.or(in_url),
        };
        check_url(&url)?;
        let folder = self.dir.join(key(&url));
        let path = folder.join(file_name(&url));
        let cached = read_sidecar(&folder).filter(|sidecar| sidecar.url == url && path.exists());

        if let (Some(cached), Some(pin)) = (&cached, &pin)
            && &cached.sha256 == pin
            && sha256_file(&path).is_ok_and(|hash| &hash == pin)
        {
            return Ok(Fetched { path, warning: None });
        }
        // A cached copy the pin doesn't rule out.
        let usable = cached.as_ref().filter(|cached| pin.as_ref().is_none_or(|pin| pin == &cached.sha256));
        let agent = self.agent();
        if let Some(cached) = usable {
            match head(&agent, &url) {
                Ok(Some(now)) if unchanged(cached, &now) && intact(&path, cached) => {
                    return Ok(Fetched { path, warning: None });
                }
                Ok(_) => {}
                Err(why) => return offline(&url, path, cached, &why),
            }
        }
        match self.download(&agent, &url, &folder, &path, pin.as_deref()) {
            Ok(()) => Ok(Fetched { path, warning: None }),
            Err(Failed::Unreachable(why)) => match usable {
                Some(cached) => offline(&url, path, cached, &why),
                None => Err(Problem::Unreachable(format!("fetching {url}: {why}, and there's no cached copy"))),
            },
            Err(Failed::Refused(why)) => Err(Problem::Refused(format!("fetching {url}: {why}"))),
        }
    }

    /// Whether `url` could be fetched now, asked with a HEAD and nothing
    /// downloaded. A warning when only the cached copy would do.
    pub fn probe(&self, url: &str) -> Result<Option<String>, Problem> {
        let (url, pinned) = split_pin(url)?;
        check_url(&url)?;
        let folder = self.dir.join(key(&url));
        let path = folder.join(file_name(&url));
        let cached = read_sidecar(&folder)
            .filter(|sidecar| sidecar.url == url && pinned.as_ref().is_none_or(|pin| pin == &sidecar.sha256))
            .filter(|sidecar| intact(&path, sidecar));
        // A cached copy that matches its pin is used without asking.
        if pinned.is_some() && cached.is_some() {
            return Ok(None);
        }
        let why = match self.agent().head(&url).call() {
            // As for a fetch (`head`): a server may refuse HEAD and allow GET.
            Ok(reply) if reply.status().is_success() || matches!(reply.status().as_u16(), 403 | 405 | 501) => {
                return Ok(None);
            }
            Ok(reply) if reply.status().as_u16() < 500 => {
                return Err(Problem::Refused(format!("{url}: the server answered {}", reply.status().as_u16())));
            }
            Ok(reply) => format!("the server answered {}", reply.status().as_u16()),
            Err(error) => match unreachable(error) {
                Failed::Unreachable(why) | Failed::Refused(why) => why,
            },
        };
        match cached {
            Some(cached) => Ok(offline(&url, path, &cached, &why)?.warning),
            None => Err(Problem::Unreachable(format!("{url}: {why}, and there's no cached copy"))),
        }
    }

    fn agent(&self) -> ureq::Agent {
        let roots =
            if self.roots.is_empty() { RootCerts::WebPki } else { RootCerts::Specific(Arc::new(self.roots.clone())) };
        // ring, as for a test's `http` requests (`values/http.rs`).
        #[allow(deprecated)]
        let crypto = rustls::crypto::ring::default_provider();
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(roots)
            .unversioned_rustls_crypto_provider(Arc::new(crypto))
            .build();
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(CONNECT))
            .timeout_recv_response(Some(REPLY))
            .timeout_recv_body(Some(BODY))
            .user_agent(concat!("slate/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build()
            .into()
    }

    /// Downloads `url` to a `.part` beside `path`, checks it, and moves it
    /// and its sidecar into place.
    fn download(
        &self,
        agent: &ureq::Agent,
        url: &str,
        folder: &Path,
        path: &Path,
        pin: Option<&str>,
    ) -> Result<(), Failed> {
        let local = |what: &str, error: std::io::Error| Failed::Refused(format!("{what}: {error}"));
        std::fs::create_dir_all(folder).map_err(|error| local(&format!("making {}", folder.display()), error))?;
        let reply = agent.get(url).call().map_err(unreachable)?;
        let status = reply.status().as_u16();
        if status >= 500 {
            return Err(Failed::Unreachable(format!("the server answered {status}")));
        }
        if !(200..300).contains(&status) {
            return Err(Failed::Refused(format!("the server answered {status}")));
        }
        let head = read_head(reply.headers());
        let part = folder.join(format!(
            "{}.{}.part",
            path.file_name().unwrap_or_default().to_string_lossy(),
            std::process::id()
        ));
        let written = write_part(reply.into_body().into_reader(), &part);
        let (size, sha256, md5) = match written {
            Ok(sums) => sums,
            Err(failed) => {
                let _ = std::fs::remove_file(&part);
                return Err(failed);
            }
        };
        let wrong = |why: String| {
            let _ = std::fs::remove_file(&part);
            Err(Failed::Refused(why))
        };
        if let Some(length) = head.size
            && length != size
        {
            return wrong(format!("it came to {size} bytes, and the server said {length}"));
        }
        if let Some(pin) = pin
            && pin != sha256
        {
            return wrong(format!("its SHA-256 is {sha256}, not the {pin} it's pinned to"));
        }
        if let Some(expected) = &head.md5
            && expected != &md5
        {
            return wrong(format!("its MD5 is {md5}, and the server said {expected}"));
        }
        std::fs::rename(&part, path)
            .map_err(|error| local(&format!("moving the download to {}", path.display()), error))?;
        let sidecar = Sidecar {
            url: url.to_owned(),
            etag: head.etag,
            size: Some(size),
            last_modified: head.last_modified,
            sha256,
        };
        write_sidecar(folder, &sidecar).map_err(|error| local("writing the sidecar", error))
    }
}

/// The cached copy, when it still matches its sidecar, with a warning that
/// says why it's used.
fn offline(url: &str, path: PathBuf, cached: &Sidecar, why: &str) -> Result<Fetched, Problem> {
    if !intact(&path, cached) {
        return Err(Problem::Unreachable(format!(
            "fetching {url}: {why}, and the cached copy {} no longer matches its SHA-256",
            path.display()
        )));
    }
    let warning = format!("couldn't reach {url} ({why}); using the cached copy {}", path.display());
    Ok(Fetched { path, warning: Some(warning) })
}

/// Whether the file is the one the sidecar describes.
fn intact(path: &Path, cached: &Sidecar) -> bool {
    sha256_file(path).is_ok_and(|hash| hash == cached.sha256)
}

/// Whether the server's head says the build is the cached one: its ETag and
/// size, or with no ETag its Last-Modified and size, unchanged. A server
/// that says neither can't tell, so it's fetched again.
fn unchanged(cached: &Sidecar, now: &Head) -> bool {
    let size = now.size.is_none() || now.size == cached.size;
    match (&now.etag, &now.last_modified) {
        (Some(etag), _) => size && cached.etag.as_ref() == Some(etag),
        (None, Some(modified)) => size && cached.etag.is_none() && cached.last_modified.as_ref() == Some(modified),
        (None, None) => false,
    }
}

/// The server's head for `url`; `None` when it doesn't answer HEAD with a
/// 2xx, so the build is fetched and the GET's answer says what's wrong: a
/// 405 or 501, or a 403 from a link signed for GET only, are no reason to
/// stop.
fn head(agent: &ureq::Agent, url: &str) -> Result<Option<Head>, String> {
    let reply = agent.head(url).call().map_err(|error| match unreachable(error) {
        Failed::Unreachable(why) | Failed::Refused(why) => why,
    })?;
    Ok(reply.status().is_success().then(|| read_head(reply.headers())))
}

fn unreachable(error: ureq::Error) -> Failed {
    Failed::Unreachable(match error {
        ureq::Error::Timeout(_) => "the server didn't answer in time".to_owned(),
        ureq::Error::HostNotFound => "its host wasn't found".to_owned(),
        ureq::Error::ConnectionFailed => "it couldn't connect".to_owned(),
        ureq::Error::Io(error) => format!("it couldn't connect: {error}"),
        error => error.to_string(),
    })
}

fn read_head(headers: &ureq::http::HeaderMap) -> Head {
    let text =
        |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(|value| value.trim().to_owned());
    let etag = text("etag");
    // An MD5 the server says outright, else an ETag that is one: a strong
    // ETag of 32 hex digits, as S3 and Google Cloud Storage give.
    let md5 = text("content-md5")
        .and_then(|value| base64_md5(&value))
        .or_else(|| text("x-goog-hash")?.split(',').find_map(|part| base64_md5(part.trim().strip_prefix("md5=")?)))
        .or_else(|| {
            let tag = etag.as_deref()?.strip_prefix('"')?.strip_suffix('"')?;
            (tag.len() == 32 && tag.chars().all(|c| c.is_ascii_hexdigit())).then(|| tag.to_ascii_lowercase())
        });
    Head {
        etag,
        size: text("content-length").and_then(|value| value.parse().ok()),
        last_modified: text("last-modified"),
        md5,
    }
}

/// A base64 MD5, as hex.
fn base64_md5(value: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(value).ok()?;
    (bytes.len() == 16).then(|| hex(&bytes))
}

/// Writes `body` to `part`, and gives its length, SHA-256 and MD5.
fn write_part(mut body: impl Read, part: &Path) -> Result<(u64, String, String), Failed> {
    let mut file =
        File::create(part).map_err(|error| Failed::Refused(format!("writing {}: {error}", part.display())))?;
    let mut sha256 = ring::digest::Context::new(&ring::digest::SHA256);
    let mut md5 = md5::Md5::new();
    let mut buffer = vec![0; 1 << 16];
    let mut size = 0u64;
    loop {
        let read = match body.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Failed::Unreachable(format!("the download broke off: {error}"))),
        };
        sha256.update(&buffer[..read]);
        md5.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .map_err(|error| Failed::Refused(format!("writing {}: {error}", part.display())))?;
        size += read as u64;
    }
    file.sync_all().map_err(|error| Failed::Refused(format!("writing {}: {error}", part.display())))?;
    Ok((size, hex(sha256.finish().as_ref()), hex(&md5.finalize())))
}

fn read_sidecar(folder: &Path) -> Option<Sidecar> {
    serde_json::from_slice(&std::fs::read(folder.join(SIDECAR)).ok()?).ok()
}

/// Writes the sidecar through a file beside it, so it's whole or not there.
fn write_sidecar(folder: &Path, sidecar: &Sidecar) -> std::io::Result<()> {
    let part = folder.join(format!("{SIDECAR}.{}.part", std::process::id()));
    std::fs::write(&part, serde_json::to_vec_pretty(sidecar).expect("a sidecar is JSON"))?;
    std::fs::rename(&part, folder.join(SIDECAR))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|error| format!("reading {}: {error}", path.display()))?;
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0; 1 << 16];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => context.update(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(format!("reading {}: {error}", path.display())),
        }
    }
    Ok(hex(context.finish().as_ref()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `url` without a `#sha256=<hex>` at its end, and that hex.
fn split_pin(url: &str) -> Result<(String, Option<String>), Problem> {
    match url.split_once('#') {
        Some((url, fragment)) => match fragment.strip_prefix("sha256=") {
            Some(hex) => Ok((url.to_owned(), Some(pin_hex(hex)?))),
            None => Ok((url.to_owned(), None)),
        },
        None => Ok((url.to_owned(), None)),
    }
}

/// A pinned SHA-256: 64 hex digits, in lower case.
fn pin_hex(text: &str) -> Result<String, Problem> {
    let hex = text.trim().to_ascii_lowercase();
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Problem::Refused(format!("{text:?} isn't a SHA-256: it's 64 hex digits")));
    }
    Ok(hex)
}

/// Builds come over https. Plain http only reaches this machine: a build
/// that runs on a device shouldn't cross a network anyone can change it on.
fn check_url(url: &str) -> Result<(), Problem> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Ok(());
    }
    let Some(rest) = lower.strip_prefix("http://") else {
        return Err(Problem::Refused(format!("{url} isn't a URL slate fetches: it starts with https://")));
    };
    let host = rest.split(['/', '?']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = if host.starts_with('[') {
        host.split_once(']').map_or(host, |(inside, _)| inside.trim_start_matches('['))
    } else {
        host.split(':').next().unwrap_or_default()
    };
    if matches!(host, "localhost" | "127.0.0.1" | "::1") {
        return Ok(());
    }
    Err(Problem::Refused(format!("{url} is plain http: slate fetches builds over https, or http on this machine")))
}

/// The cache folder for `url`: the first 16 hex digits of its SHA-256.
fn key(url: &str) -> String {
    hex(&ring::digest::digest(&ring::digest::SHA256, url.as_bytes()).as_ref()[..8])
}

/// The file a URL names: the last part of its path, with `%xx` read and
/// anything but letters, digits and `.-_+` made `_`. `build` when the path
/// names none.
fn file_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let after_host = path.split_once("://").map_or(path, |(_, rest)| rest);
    let last = after_host.split_once('/').map_or("", |(_, path)| path).rsplit('/').next().unwrap_or_default();
    let name: String = percent_decode(last)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') { c } else { '_' })
        .collect();
    if name.trim_matches('.').is_empty() || name == SIDECAR { "build".to_owned() } else { name }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let Some(byte) = text.get(at + 1..at + 3).and_then(|two| u8::from_str_radix(two, 16).ok())
        {
            out.push(byte);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
#[path = "builds_tests.rs"]
pub(crate) mod tests;
