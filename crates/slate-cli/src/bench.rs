//! `slate bench os-taps`: how long the OS's touches take on a device, timed
//! on the Mac with a monotonic clock ([`Instant`]) around each call to the
//! device's [`Touch`] backend, the same calls a step `like a finger` makes.
//!
//! What it measures, in this order, against whatever app is in front:
//!
//! - **connect**: a backend made afresh until its first answer from the
//!   device, the screen's size, which every gesture needs before it can be
//!   sent. On a simulator that includes finding its udid. On a real iPhone
//!   the first one is cold or warm, as slate found its kept-warm worker,
//!   and the rest are warm.
//! - **first tap**: the first tap on that new backend.
//! - **tap**, **swipe**, **screen read** (the OS's accessibility, as
//!   `tap os` reads it), **screen size**, then **back** and **home** (last,
//!   as they leave the app), each `--reps` times on one backend.
//!
//! Each time is all a call costs: starting any process it runs, the round
//! trip to the device and back, and the gesture's own length (a swipe's
//! move, the simulator's edge swipe for Back), which is reported on its own
//! too so the rest can be told apart. The pause between repetitions isn't
//! counted.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::connect::System;
use crate::report::Exit;
use crate::touch::{Android, BACK_MS, Iphone, Simulator, Touch};

#[derive(Debug, clap::Args)]
pub struct OsTapsArgs {
    /// The device: an Android serial as `adb devices` lists it, a real iPhone's udid, or a simulator's udid or
    /// name (or `booted`).
    #[arg(long)]
    pub device: String,
    /// How many times each gesture is timed.
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..))]
    pub reps: u32,
    /// How many fresh backends connect is timed on.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..))]
    pub connects: u32,
    /// Where taps land and swipes start, X,Y in the device's units (pixels on Android, points on iOS).
    /// The status bar, a quarter of the way across, when left out: nothing there changes the app.
    #[arg(long, value_parser = point, value_name = "X,Y")]
    pub at: Option<(i32, i32)>,
    /// How long each swipe moves, in milliseconds.
    #[arg(long, default_value_t = 100)]
    pub swipe_ms: u64,
    /// Milliseconds to wait between repetitions, so two taps aren't a double tap. Not counted.
    #[arg(long, default_value_t = 150)]
    pub gap: u64,
    /// Leave these out: tap, swipe, screen-read, screen-size, back, home.
    #[arg(long, value_delimiter = ',', value_parser = measure_name)]
    pub skip: Vec<String>,
    /// What to call the route in the results, for when it isn't the one slate picks for the device.
    #[arg(long)]
    pub route: Option<String>,
    /// Write every time taken, as JSON, to this file.
    #[arg(long)]
    pub json: Option<PathBuf>,
}

/// The gestures that can be left out with `--skip`.
const MEASURES: [&str; 6] = ["tap", "swipe", "screen-read", "screen-size", "back", "home"];

fn measure_name(text: &str) -> Result<String, String> {
    MEASURES
        .contains(&text)
        .then(|| text.to_owned())
        .ok_or_else(|| format!("{text:?} isn't one of {}", MEASURES.join(", ")))
}

fn point(text: &str) -> Result<(i32, i32), String> {
    let (x, y) = text.split_once(',').ok_or_else(|| format!("{text:?} isn't X,Y"))?;
    let number = |n: &str| n.trim().parse::<i32>().map_err(|_| format!("{text:?} isn't X,Y in whole numbers"));
    Ok((number(x)?, number(y)?))
}

/// How a device is touched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Android,
    Simulator,
    Iphone,
}

impl Kind {
    /// The route slate takes to the device today.
    fn route(self) -> &'static str {
        match self {
            Kind::Android => "slate's injector, one app_process for the run",
            Kind::Simulator if std::env::var(crate::touch::IDB_ROUTE).is_ok_and(|route| route == "cli") => {
                "idb ui, an idb process a touch"
            }
            Kind::Simulator => "idb_companion over gRPC, one connection a run",
            Kind::Iphone => "CoreDevice HID, a worker kept warm between runs",
        }
    }

    /// How long Back's own gesture takes: a key on Android, an edge swipe
    /// on iOS.
    fn back_ms(self) -> u64 {
        match self {
            Kind::Android => 0,
            Kind::Simulator | Kind::Iphone => BACK_MS,
        }
    }

    /// What to leave out: `skip`, and on a real iPhone the screen read,
    /// which slate can't do there yet.
    fn skips(self, skip: &[String]) -> Vec<String> {
        let mut skip = skip.to_vec();
        if self == Kind::Iphone && !skip.iter().any(|each| each == "screen-read") {
            skip.push("screen-read".into());
        }
        skip
    }

    fn backend(self, device: &str) -> Box<dyn Touch> {
        match self {
            Kind::Android => Box::new(Android::new(Some(device.to_owned()), Box::new(System))),
            Kind::Simulator => Box::new(Simulator::new(device.to_owned(), Box::new(System))),
            Kind::Iphone => Box::new(Iphone::new(device.to_owned(), Box::new(System))),
        }
    }
}

/// A real iPhone when `device` is a udid in a phone's own form, an Android
/// device when `adb devices` lists it as ready, else a simulator.
fn kind_of(device: &str) -> Kind {
    if is_phone_udid(device) {
        return Kind::Iphone;
    }
    let listed =
        Command::new("adb").arg("devices").output().map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
    let android = listed.is_ok_and(|listed| {
        listed.lines().any(|line| line.split_whitespace().collect::<Vec<_>>() == [device, "device"])
    });
    if android { Kind::Android } else { Kind::Simulator }
}

/// Whether `id` is a real iPhone's udid: 8 and 16 hex digits since the
/// iPhone XS, 40 before. A simulator's is a UUID, 8-4-4-4-12.
fn is_phone_udid(id: &str) -> bool {
    let hex = |part: &str, len: usize| part.len() == len && part.chars().all(|c| c.is_ascii_hexdigit());
    match id.split_once('-') {
        Some((chip, ecid)) => hex(chip, 8) && hex(ecid, 16),
        None => hex(id, 40),
    }
}

/// The times one thing took, in milliseconds, in the order taken.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Measure {
    pub name: &'static str,
    pub samples_ms: Vec<f64>,
    /// How long the gesture itself lasts on the device, in each sample.
    pub gesture_ms: Option<u64>,
}

impl Measure {
    fn first(&self) -> f64 {
        self.samples_ms[0]
    }

    /// The `p`th percentile, by nearest rank.
    pub fn percentile(&self, p: f64) -> f64 {
        let mut sorted = self.samples_ms.clone();
        sorted.sort_by(f64::total_cmp);
        let rank = ((p / 100. * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
        sorted[rank - 1]
    }

    fn max(&self) -> f64 {
        self.samples_ms.iter().copied().fold(f64::MIN, f64::max)
    }
}

/// A bench's results, as `--json` writes them.
#[derive(Debug, Serialize)]
pub struct Results {
    pub date: String,
    pub commit: String,
    pub device: String,
    pub kind: Kind,
    pub route: String,
    pub screen: (u32, u32),
    pub at: (i32, i32),
    pub reps: u32,
    pub gap_ms: u64,
    pub measures: Vec<Measure>,
}

impl Results {
    fn get(&self, name: &str) -> Option<&Measure> {
        self.measures.iter().find(|measure| measure.name == name)
    }

    /// Every measure, a line each, as a Markdown table.
    pub fn table(&self) -> String {
        let mut out =
            String::from("| Measure | n | First | p50 | p95 | Max | Gesture itself |\n|---|--:|--:|--:|--:|--:|--:|\n");
        for measure in &self.measures {
            let gesture = measure.gesture_ms.map_or("–".into(), |ms| format!("{ms}"));
            out += &format!(
                "| {} | {} | {} | {} | {} | {} | {gesture} |\n",
                measure.name,
                measure.samples_ms.len(),
                ms(measure.first()),
                ms(measure.percentile(50.)),
                ms(measure.percentile(95.)),
                ms(measure.max()),
            );
        }
        out
    }

    /// The run as one row of a device's table in `docs/os-taps-speed.md`.
    pub fn row(&self) -> String {
        let both = |name: &str| {
            self.get(name).map_or("–".into(), |m| format!("{} / {}", ms(m.percentile(50.)), ms(m.percentile(95.))))
        };
        let connect =
            self.get("connect").map_or("–".into(), |m| format!("{} ({})", ms(m.first()), ms(m.percentile(50.))));
        let first = self.get("first tap").map_or("–".into(), |m| ms(m.first()));
        format!(
            "| {} | {} | {} | {connect} | {first} | {} | {} | {} | {} | {} | {} |",
            self.date,
            self.commit,
            self.route,
            both("tap"),
            both("swipe"),
            both("screen read"),
            both("screen size"),
            both("back"),
            both("home"),
        )
    }
}

/// The header of a device's table in `docs/os-taps-speed.md`.
pub const ROW_HEADER: &str = "| Date | Commit | Route | Connect first (p50) | First tap | Tap p50 / p95 | \
Swipe p50 / p95 | Screen read p50 / p95 | Screen size p50 / p95 | Back p50 / p95 | Home p50 / p95 |\n\
|---|---|---|--:|--:|--:|--:|--:|--:|--:|--:|";

/// Milliseconds, whole above 10, to a tenth below.
fn ms(value: f64) -> String {
    if value >= 10. { format!("{value:.0}") } else { format!("{value:.1}") }
}

/// How long `call` took, in milliseconds, or why it failed.
fn timed<T>(call: impl FnOnce() -> Result<T, String>) -> Result<(f64, T), String> {
    let start = Instant::now();
    let value = call()?;
    Ok((start.elapsed().as_secs_f64() * 1000., value))
}

/// What a bench is asked to do, apart from the device.
pub struct Plan {
    pub reps: u32,
    pub connects: u32,
    pub at: Option<(i32, i32)>,
    pub swipe_ms: u64,
    pub back_ms: u64,
    pub gap: Duration,
    pub skip: Vec<String>,
}

/// What a bench found: the screen, where it touched and each measure.
pub struct Found {
    pub screen: (u32, u32),
    pub at: (i32, i32),
    pub measures: Vec<Measure>,
}

/// Times each measure on backends `backend` makes, telling each one done on
/// `progress`.
pub fn bench(
    backend: &dyn Fn() -> Box<dyn Touch>,
    plan: &Plan,
    progress: &mut dyn FnMut(&Measure),
) -> Result<Found, String> {
    let mut measures = Vec::new();
    let mut done = |measure: Measure, measures: &mut Vec<Measure>| {
        progress(&measure);
        measures.push(measure);
    };

    let touch = backend();
    let (took, screen) = timed(|| touch.screen()).map_err(|why| format!("connect: {why}"))?;
    let mut connect = vec![took];
    let at = plan.at.unwrap_or(((screen.0 / 4) as i32, (screen.1 as f32 * 0.02).round() as i32));
    let (first, ()) = timed(|| touch.tap(at.0, at.1, 1)).map_err(|why| format!("first tap: {why}"))?;
    for _ in 1..plan.connects {
        std::thread::sleep(plan.gap);
        let fresh = backend();
        connect.push(timed(|| fresh.screen()).map_err(|why| format!("connect: {why}"))?.0);
    }
    done(Measure { name: "connect", samples_ms: connect, gesture_ms: None }, &mut measures);
    done(Measure { name: "first tap", samples_ms: vec![first], gesture_ms: Some(0) }, &mut measures);

    let swipe_to = (at.0.saturating_add((screen.0 / 4) as i32).min(screen.0 as i32 - 1), at.1);
    type Call<'a> = Box<dyn Fn() -> Result<(), String> + 'a>;
    let touch = &*touch;
    let gestures: [(&str, &'static str, Option<u64>, Call); 6] = [
        ("tap", "tap", Some(0), Box::new(|| touch.tap(at.0, at.1, 1))),
        ("swipe", "swipe", Some(plan.swipe_ms), Box::new(|| touch.swipe(at, swipe_to, plan.swipe_ms))),
        ("screen-read", "screen read", None, Box::new(|| touch.elements().map(drop))),
        ("screen-size", "screen size", None, Box::new(|| touch.screen().map(drop))),
        ("back", "back", Some(plan.back_ms), Box::new(|| touch.back())),
        ("home", "home", Some(0), Box::new(|| touch.home())),
    ];
    for (flag, name, gesture_ms, call) in gestures {
        if plan.skip.iter().any(|skip| skip == flag) {
            continue;
        }
        let mut samples = Vec::with_capacity(plan.reps as usize);
        for n in 0..plan.reps {
            std::thread::sleep(plan.gap);
            samples.push(timed(&call).map_err(|why| format!("{name}, {} of {}: {why}", n + 1, plan.reps))?.0);
        }
        done(Measure { name, samples_ms: samples, gesture_ms }, &mut measures);
    }
    Ok(Found { screen, at, measures })
}

/// The day, as `date +%F` gives it.
fn today() -> String {
    let date = Command::new("date").arg("+%F").output();
    date.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned()).unwrap_or_else(|_| "?".into())
}

/// The commit checked out, short, with `+` when there are changes.
fn commit() -> String {
    let git = |args: &[&str]| Command::new("git").args(args).output().ok().filter(|out| out.status.success());
    let Some(head) = git(&["rev-parse", "--short", "HEAD"]) else { return "?".into() };
    let head = String::from_utf8_lossy(&head.stdout).trim().to_owned();
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|out| !out.stdout.is_empty());
    if dirty { format!("{head}+") } else { head }
}

/// `slate bench os-taps`.
pub fn os_taps(args: &OsTapsArgs) -> Result<(), Exit> {
    let kind = kind_of(&args.device);
    let route = args.route.clone().unwrap_or_else(|| kind.route().to_owned());
    eprintln!("benching {} ({route}), {} reps each…", args.device, args.reps);
    let plan = Plan {
        reps: args.reps,
        connects: args.connects,
        at: args.at,
        swipe_ms: args.swipe_ms,
        back_ms: kind.back_ms(),
        gap: Duration::from_millis(args.gap),
        skip: kind.skips(&args.skip),
    };
    let mut progress = |measure: &Measure| {
        eprintln!("  {}: p50 {} ms", measure.name, ms(measure.percentile(50.)));
    };
    let found = bench(&|| kind.backend(&args.device), &plan, &mut progress).map_err(Exit::connect)?;
    let results = Results {
        date: today(),
        commit: commit(),
        device: args.device.clone(),
        kind,
        route,
        screen: found.screen,
        at: found.at,
        reps: args.reps,
        gap_ms: args.gap,
        measures: found.measures,
    };
    println!(
        "{} · {} · {} ({:?}, {}x{}) · {} · touching {},{} · {} reps, {} ms apart\n",
        results.date,
        results.commit,
        results.device,
        results.kind,
        results.screen.0,
        results.screen.1,
        results.route,
        results.at.0,
        results.at.1,
        results.reps,
        results.gap_ms
    );
    println!("{}", results.table());
    println!("Row for docs/os-taps-speed.md:\n\n{ROW_HEADER}\n{}", results.row());
    if let Some(path) = &args.json {
        let json = serde_json::to_string_pretty(&results).map_err(|error| Exit::connect(error.to_string()))?;
        std::fs::write(path, json + "\n")
            .map_err(|error| Exit::connect(format!("writing {}: {error}", path.display())))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::touch::fake;

    fn plan() -> Plan {
        Plan {
            reps: 3,
            connects: 2,
            at: None,
            swipe_ms: 100,
            back_ms: 0,
            gap: Duration::ZERO,
            skip: vec!["home".into()],
        }
    }

    #[test]
    fn times_each_gesture_through_the_backend() {
        let adb = fake::Adb::default();
        let backend = || Box::new(Android::new(Some("emulator-5554".into()), Box::new(adb.clone()))) as Box<dyn Touch>;
        let mut told = Vec::new();
        let found = bench(&backend, &plan(), &mut |measure| told.push(measure.name)).unwrap();
        assert_eq!(found.screen, (1080, 2340));
        assert_eq!(found.at, (270, 47), "the status bar, a quarter across");
        assert_eq!(told, ["connect", "first tap", "tap", "swipe", "screen read", "screen size", "back"]);
        let counts: Vec<usize> = found.measures.iter().map(|measure| measure.samples_ms.len()).collect();
        assert_eq!(counts, [2, 1, 3, 3, 3, 3, 3]);
        let inputs = fake::inputs(&adb);
        assert_eq!(inputs[0], "input tap 270 47", "the first tap");
        assert_eq!(inputs[4], "input swipe 270 47 540 47 100");
        assert!(!inputs.iter().any(|input| input.contains("KEYCODE_HOME")), "home is skipped");
        assert_eq!(inputs.iter().filter(|input| input.contains("KEYCODE_BACK")).count(), 3);
    }

    #[test]
    fn says_which_call_failed() {
        /// A screen whose swipes fail.
        struct NoSwipes;
        impl Touch for NoSwipes {
            fn name(&self) -> String {
                "no swipes".into()
            }
            fn units(&self) -> crate::touch::Units {
                crate::touch::Units::Points
            }
            fn screen(&self) -> Result<(u32, u32), String> {
                Ok((402, 874))
            }
            fn tap(&self, _: i32, _: i32, _: u32) -> Result<(), String> {
                Ok(())
            }
            fn swipe(&self, _: (i32, i32), _: (i32, i32), _: u64) -> Result<(), String> {
                Err("companion went away".into())
            }
            fn key(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn back(&self) -> Result<(), String> {
                Ok(())
            }
            fn home(&self) -> Result<(), String> {
                Ok(())
            }
            fn elements(&self) -> Result<Vec<crate::touch::Element>, String> {
                Ok(Vec::new())
            }
        }
        let failed = bench(&|| Box::new(NoSwipes), &plan(), &mut |_| {}).err().unwrap();
        assert_eq!(failed, "swipe, 1 of 3: companion went away");
    }

    #[test]
    fn tells_a_real_iphone_by_its_udid() {
        assert!(is_phone_udid("00008140-0004510C2E88801C"));
        assert!(is_phone_udid(&"a1".repeat(20)));
        assert!(!is_phone_udid("82CEBEAA-1C06-47C1-9E2E-481C3C268E94"), "a simulator's");
        assert!(!is_phone_udid("emulator-5554"));
        assert_eq!(Kind::Iphone.skips(&[]), ["screen-read"]);
        assert_eq!(Kind::Simulator.skips(&["home".into()]), ["home"]);
    }

    #[test]
    fn percentiles_by_nearest_rank() {
        let measure = Measure { name: "tap", samples_ms: (1..=30).rev().map(f64::from).collect(), gesture_ms: Some(0) };
        assert_eq!(measure.percentile(50.), 15.);
        assert_eq!(measure.percentile(95.), 29.);
        assert_eq!(measure.percentile(100.), 30.);
        assert_eq!(measure.first(), 30.);
        let one = Measure { name: "first tap", samples_ms: vec![4.25], gesture_ms: Some(0) };
        assert_eq!((one.percentile(50.), one.percentile(95.)), (4.25, 4.25));
    }

    #[test]
    fn writes_a_row_for_the_doc() {
        let measure = |name, samples: &[f64]| Measure { name, samples_ms: samples.to_vec(), gesture_ms: None };
        let results = Results {
            date: "2026-12-15".into(),
            commit: "abc1234".into(),
            device: "emulator-5554".into(),
            kind: Kind::Android,
            route: Kind::Android.route().into(),
            screen: (1080, 2340),
            at: (270, 47),
            reps: 2,
            gap_ms: 150,
            measures: vec![
                measure("connect", &[412.3, 80., 90.]),
                measure("first tap", &[95.]),
                measure("tap", &[60., 70.]),
                measure("swipe", &[160., 9.26]),
            ],
        };
        assert_eq!(
            results.row(),
            "| 2026-12-15 | abc1234 | slate's injector, one app_process for the run | 412 (90) | 95 | 60 / 70 \
             | 9.3 / 160 | – | – | – | – |"
        );
        assert_eq!(ROW_HEADER.lines().next().unwrap().matches('|').count(), results.row().matches('|').count());
        assert!(results.table().contains("| connect | 3 | 412 | 90 | 412 | 412 | – |"), "{}", results.table());
        assert_eq!(point("10, 20"), Ok((10, 20)));
        assert!(point("10").is_err());
        assert!(measure_name("tapp").unwrap_err().contains("tap, swipe"));
    }
}
