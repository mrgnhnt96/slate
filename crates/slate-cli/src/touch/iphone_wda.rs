//! WebDriverAgent, the XCUITest runner that touches an iPhone older than
//! iOS 27, whose HID service doesn't take touches from the Mac. slate
//! fetches its pinned source once and builds it once for each phone, signed
//! with the Mac's Apple team; the HID worker runs the build with
//! `xcodebuild test-without-building` and reaches it through the phone's
//! tunnel.
//!
//! The source goes in `$SLATE_HOME/iphone/wda/src`, a phone's build in
//! `$SLATE_HOME/iphone/wda/<udid>`, which is where the worker looks.

use std::path::{Path, PathBuf};

use crate::connect::Tools;

/// Where WebDriverAgent's source comes from.
const REPO: &str = "https://github.com/appium/WebDriverAgent.git";

/// The release slate was written and proven against.
pub const TAG: &str = "v16.15.3";

/// The Apple team to sign it with, when the Mac's certificates don't say.
pub const TEAM_VAR: &str = "SLATE_IOS_TEAM";

/// The kind of certificate that signs an app for a phone of the team's.
const CERTIFICATE: &str = "Apple Development";

/// Builds WebDriverAgent for the phone `udid` into `home/wda/<udid>`,
/// fetching its source first when it isn't there. Building for the phone
/// itself lets Xcode add it to the team's devices and its profile.
pub fn build(tools: &mut dyn Tools, home: &Path, udid: &str) -> Result<(), String> {
    let team = team(tools)?;
    let folder = home.join("wda");
    let source = folder.join("src");
    if !source.join(".git").exists() {
        eprintln!("slate: fetching WebDriverAgent {TAG}, once…");
        let _ = std::fs::remove_dir_all(&source);
        let clone = ["clone", "-q", "-c", "advice.detachedHead=false", "--depth", "1", "--branch", TAG, REPO];
        let mut args = words(&clone);
        args.push(text(&source));
        tools.run("git", &args, &[]).map_err(|why| format!("fetching WebDriverAgent: {why}"))?;
    }
    eprintln!("slate: building WebDriverAgent for iPhone {udid}, signed by team {team}, once (a few minutes)…");
    let built = built(home, udid);
    let project = source.join("WebDriverAgent.xcodeproj");
    let mut args = words(&["build-for-testing", "-quiet", "-project"]);
    args.extend([text(&project), "-scheme".into(), "WebDriverAgentRunner".into()]);
    args.extend(["-destination".into(), format!("id={udid}"), "-derivedDataPath".into(), text(&built)]);
    args.extend(["-allowProvisioningUpdates".into(), format!("DEVELOPMENT_TEAM={team}")]);
    args.extend(["CODE_SIGN_STYLE=Automatic".into(), format!("PRODUCT_BUNDLE_IDENTIFIER={}", bundle(&team))]);
    tools.run("xcodebuild", &args, &[]).map_err(|why| {
        format!(
            "building WebDriverAgent for iPhone {udid}: {why}\nXcode signs it with team {team}: sign in to that \
             team in Xcode's settings, or give another with {TEAM_VAR}"
        )
    })?;
    Ok(())
}

/// The runner's bundle id, one of the team's own: a bundle id is taken
/// for every team once one has it.
fn bundle(team: &str) -> String {
    format!("dev.slate.wda.{}", team.to_lowercase())
}

/// The team to sign with: [`TEAM_VAR`], else the one team the Mac's
/// development certificates are for.
fn team(tools: &mut dyn Tools) -> Result<String, String> {
    if let Some(team) = std::env::var(TEAM_VAR).ok().filter(|team| !team.trim().is_empty()) {
        return Ok(team.trim().to_owned());
    }
    let listed = tools
        .run("security", &words(&["find-certificate", "-a", "-c", CERTIFICATE, "-p"]), &[])
        .unwrap_or_default();
    let mut teams: Vec<String> = pems(&listed).iter().filter_map(|der| unit(der)).collect();
    teams.sort();
    teams.dedup();
    match &teams[..] {
        [team] => Ok(team.clone()),
        [] => Err(format!(
            "this Mac has no {CERTIFICATE} certificate to sign WebDriverAgent with: sign in to your Apple team \
             in Xcode's settings, or give its id with {TEAM_VAR}"
        )),
        many => Err(format!(
            "this Mac's {CERTIFICATE} certificates are for teams {}: say which signs WebDriverAgent with {TEAM_VAR}",
            many.join(", ")
        )),
    }
}

/// The certificates in PEM text, as DER.
fn pems(listed: &str) -> Vec<Vec<u8>> {
    listed
        .split("-----BEGIN CERTIFICATE-----")
        .skip(1)
        .filter_map(|rest| base64(rest.split("-----END CERTIFICATE-----").next()?))
        .collect()
}

/// A certificate's subject's organizational unit, which on an Apple one is
/// its team's id. The issuer, which has one too ("G3"), comes first.
fn unit(der: &[u8]) -> Option<String> {
    const OU: [u8; 5] = [0x06, 0x03, 0x55, 0x04, 0x0B];
    let at = der.windows(OU.len()).rposition(|window| window == OU)? + OU.len();
    let (&tag, rest) = der[at..].split_first()?;
    let (&length, rest) = rest.split_first()?;
    // A UTF8String, PrintableString or IA5String, short enough for one
    // length byte.
    if !matches!(tag, 0x0C | 0x13 | 0x16) || length >= 0x80 {
        return None;
    }
    let value = rest.get(..length as usize)?;
    String::from_utf8(value.to_vec()).ok().filter(|team| !team.is_empty())
}

/// Standard base64, whitespace ignored.
fn base64(encoded: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let (mut bits, mut count) = (0u32, 0);
    for each in encoded.bytes().filter(|each| !each.is_ascii_whitespace() && *each != b'=') {
        let value = match each {
            b'A'..=b'Z' => each - b'A',
            b'a'..=b'z' => each - b'a' + 26,
            b'0'..=b'9' => each - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(bytes)
}

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|word| (*word).to_owned()).collect()
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Where a phone's build goes.
pub fn built(home: &Path, udid: &str) -> PathBuf {
    home.join("wda").join(udid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A certificate's DER cut down to its issuer's unit and its
    /// subject's, as base64 PEM.
    fn pem(team: &str) -> String {
        let mut der = vec![0x30, 0x10, 0x06, 0x03, 0x55, 0x04, 0x0B, 0x13, 2, b'G', b'3'];
        der.extend([0x06, 0x03, 0x55, 0x04, 0x0B, 0x0C, team.len() as u8]);
        der.extend(team.as_bytes());
        let encoded = encode(&der);
        format!("-----BEGIN CERTIFICATE-----\n{encoded}\n-----END CERTIFICATE-----\n")
    }

    fn encode(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |n, (i, byte)| n | u32::from(*byte) << (16 - 8 * i));
            for i in 0..=chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            }
            out.extend(std::iter::repeat_n('=', 3 - chunk.len()));
        }
        out
    }

    /// Records each call, and gives `security` the certificates.
    #[derive(Clone, Default)]
    struct Calls(Arc<Mutex<Vec<String>>>, String);

    impl Tools for Calls {
        fn run(&mut self, program: &str, args: &[String], _: &[(String, String)]) -> Result<String, String> {
            self.0.lock().unwrap().push(format!("{program} {}", args.join(" ")));
            Ok(if program == "security" { self.1.clone() } else { String::new() })
        }
        fn start(&mut self, _: &str, _: &[String], _: &[(String, String)], _: &Path) -> Result<u32, String> {
            unreachable!()
        }
        fn stop(&mut self, _: u32) {}
    }

    #[test]
    fn reads_the_team_from_the_development_certificates() {
        assert_eq!(base64(&encode(b"any carnal pleas")), Some(b"any carnal pleas".to_vec()));
        let mut one = Calls(Arc::default(), format!("{}{}", pem("U2G2XV3688"), pem("U2G2XV3688")));
        assert_eq!(team(&mut one).unwrap(), "U2G2XV3688", "two certificates of one team");
        let mut two = Calls(Arc::default(), format!("{}{}", pem("AAAA111111"), pem("BBBB222222")));
        let why = team(&mut two).unwrap_err();
        assert!(why.contains("AAAA111111, BBBB222222") && why.contains(TEAM_VAR), "{why}");
        let mut none = Calls::default();
        assert!(team(&mut none).unwrap_err().contains("no Apple Development certificate"));
    }

    #[test]
    fn fetches_once_and_builds_for_the_phone() {
        let home = std::env::temp_dir().join(format!("slate-wda-{}", std::process::id()));
        let mut calls = Calls(Arc::default(), pem("U2G2XV3688"));
        build(&mut calls, &home, "00008020-000130403E30003A").unwrap();
        let ran = calls.0.lock().unwrap().clone();
        assert!(ran[1].starts_with("git clone") && ran[1].contains(TAG), "{ran:?}");
        let xcodebuild = &ran[2];
        for part in [
            "xcodebuild build-for-testing",
            "-destination id=00008020-000130403E30003A",
            &format!("-derivedDataPath {}", built(&home, "00008020-000130403E30003A").display()),
            "DEVELOPMENT_TEAM=U2G2XV3688",
            "PRODUCT_BUNDLE_IDENTIFIER=dev.slate.wda.u2g2xv3688",
        ] {
            assert!(xcodebuild.contains(part), "{part} in {xcodebuild}");
        }
        std::fs::create_dir_all(home.join("wda/src/.git")).unwrap();
        calls.0.lock().unwrap().clear();
        build(&mut calls, &home, "other").unwrap();
        assert!(!calls.0.lock().unwrap().iter().any(|call| call.starts_with("git")), "fetched once");
        std::fs::remove_dir_all(&home).unwrap();
    }
}
