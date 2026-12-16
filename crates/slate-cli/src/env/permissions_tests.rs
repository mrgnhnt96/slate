//! Setup's plan for each platform, the commands it runs, and setup end to
//! end against a fake app server, a scripted `adb`/`xcrun` and the OS's
//! touches' fakes.

use std::path::Path;
use std::sync::{Arc, Mutex};

use super::*;
use crate::env::{EnvFile, FreshInstall, RecordApp, Table};
use crate::fake::{self, Fake, Reply};
use crate::report::Code;
use crate::touch::fake as touches;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const UDID: &str = "10C58C88-F29D-4B4B-9160-338B32728665";

fn env(device: &str, permissions: &str, reinstall: &str) -> Environment {
    let text = format!(
        "device = {device}\napp = \"com.example.app\"\npermissions = {permissions}\nreinstall = \"{reinstall}\""
    );
    let table: EnvFile = toml::from_str(&text).unwrap();
    Environment::resolve("setup", Table { path: Path::new("/p/slate.toml"), env: &table }, None).unwrap()
}

/// The record the build step hands permission setup.
fn base(env: &Environment) -> Record {
    Record {
        env: env.name.clone(),
        device: env.device.value.clone(),
        model: None,
        app: RecordApp { id: "com.example.app".into(), version: Some("1.2.0".into()), build: Some("15".into()) },
        build: None,
        written: "2026-12-15T14:01:40Z".into(),
        fresh_install: None,
        keychain: None,
        permissions: BTreeMap::new(),
        not_applied: Vec::new(),
    }
}

fn read(states: &[(Permission, &str)]) -> Read {
    Read {
        states: states.iter().map(|(permission, state)| (*permission, Is::named(state))).collect(),
        ..Read::default()
    }
}

fn wanted(states: &[(Permission, State)]) -> BTreeMap<Permission, State> {
    states.iter().copied().collect()
}

fn android(api: u32) -> Target {
    Target::Android { serial: Some("emulator-5554".into()), package: "com.example.app".into(), api }
}

fn simulator() -> Target {
    Target::Simulator { device: UDID.into(), bundle: "com.example.app".into() }
}

fn moves(reset: bool, then: Then) -> Route {
    Route::Move { reset, then }
}

use Permission::{Bluetooth, Calendar, Camera, Contacts, Location, Microphone, Notifications, Photos};
use State::{Denied, Granted, Limited, NotAsked, Provisional};

const DUMPSYS: &str = "Packages:
  Package [com.example.app] (1a2b3c):
    install permissions:
      android.permission.INTERNET: granted=true
    User 0: ceDataInode=8812 installed=true
      runtime permissions:
        android.permission.CAMERA: granted=false, flags=[ USER_SET|USER_FIXED ]
        android.permission.RECORD_AUDIO: granted=false, flags=[ USER_SET ]
        android.permission.ACCESS_FINE_LOCATION: granted=true, flags=[ USER_SET ]
        android.permission.READ_CONTACTS: granted=false
        android.permission.READ_CALENDAR: granted=false, flags=[ POLICY_FIXED ]
    User 10: ceDataInode=9001 installed=true
      runtime permissions:
        android.permission.CAMERA: granted=true, flags=[ USER_SET ]
";

#[test]
fn reads_an_android_permissions_state_from_its_dumpsys_line() {
    let grants = dumpsys_grants(DUMPSYS);
    let is = |name: &str| android_is(&grants[name]);
    assert_eq!(is("android.permission.CAMERA"), Is::State(Denied), "user 0's line, not user 10's");
    assert_eq!(is("android.permission.RECORD_AUDIO"), Is::Other("denied-once".into()));
    assert_eq!(is("android.permission.ACCESS_FINE_LOCATION"), Is::State(Granted));
    assert_eq!(is("android.permission.READ_CONTACTS"), Is::State(NotAsked));
    assert_eq!(is("android.permission.READ_CALENDAR"), Is::Other("fixed".into()));
    assert_eq!(grants["android.permission.INTERNET"], Grant { granted: true, flags: Vec::new() });
}

#[test]
fn reads_the_apps_own_answer() {
    let answer = json!({"permissions": {
        "camera": {"state": "not-asked"},
        "photos": {"state": "limited"},
        "location": {"state": "not-granted", "rationale": false},
        "compass": {"state": "granted"}
    }});
    let states = app_states(&answer).unwrap();
    assert_eq!(
        states,
        BTreeMap::from([(Camera, "not-asked".into()), (Photos, "limited".into()), (Location, "not-granted".into())]),
        "a name slate doesn't know is left out"
    );
    assert!(app_states(&json!({})).unwrap_err().contains("no \"permissions\""));
    assert!(app_states(&json!({"permissions": {"camera": {}}})).unwrap_err().contains("camera no state"));
}

#[test]
fn android_goes_back_with_pm_and_forward_with_the_apps_request() {
    let now = read(&[
        (Camera, "denied"),
        (Microphone, "denied-once"),
        (Location, "granted"),
        (Contacts, "not-asked"),
        (Calendar, "fixed"),
        (Photos, "not-asked"),
    ]);
    let plan = plan(
        &android(34),
        &wanted(&[
            (Camera, Granted),
            (Microphone, Denied),
            (Location, NotAsked),
            (Contacts, NotAsked),
            (Calendar, Granted),
            (Photos, Granted),
        ]),
        &now,
    );
    assert_eq!(plan[&Camera], moves(true, Then::Ask(Answer::Allow)), "denied: reset, then ask");
    assert_eq!(plan[&Photos], moves(false, Then::Ask(Answer::Allow)), "not-asked: just ask");
    assert_eq!(plan[&Microphone], moves(true, Then::SetDenied), "denied is set with flags, never a prompt");
    assert_eq!(plan[&Location], moves(true, Then::Nothing));
    assert_eq!(plan[&Contacts], Route::Already);
    assert_eq!(plan[&Calendar], Route::NotApplied("fixed by the device's policy, which slate can't change".into()));
}

#[test]
fn below_its_api_level_an_android_permission_is_granted_from_install() {
    let now = read(&[(Notifications, "granted"), (Bluetooth, "granted")]);
    let api30 = plan(&android(30), &wanted(&[(Notifications, Granted), (Bluetooth, Denied)]), &now);
    assert_eq!(api30[&Notifications], Route::Already);
    assert_eq!(api30[&Bluetooth], Route::NotApplied("Android API 30 has no bluetooth permission".into()));
    let api32 = plan(&android(32), &wanted(&[(Notifications, NotAsked)]), &now);
    assert_eq!(api32[&Notifications], Route::NotApplied("Android API 32 has no notifications permission".into()));
    assert_eq!(android_name(Photos, 32), Some("android.permission.READ_EXTERNAL_STORAGE"));
    assert_eq!(android_name(Photos, 33), Some("android.permission.READ_MEDIA_IMAGES"));
    assert_eq!(android_name(Bluetooth, 31), Some("android.permission.BLUETOOTH_CONNECT"));
}

#[test]
fn the_simulator_resets_what_simctl_privacy_has_and_needs_a_reinstall_for_the_rest() {
    let now = read(&[
        (Camera, "granted"),
        (Bluetooth, "granted"),
        (Photos, "granted"),
        (Notifications, "not-asked"),
        (Location, "not-asked"),
        (Contacts, "restricted"),
        (Microphone, "denied"),
    ]);
    let plan = plan(
        &simulator(),
        &wanted(&[
            (Camera, NotAsked),
            (Bluetooth, NotAsked),
            (Photos, Limited),
            (Notifications, Provisional),
            (Location, Denied),
            (Contacts, Granted),
            (Microphone, Granted),
        ]),
        &now,
    );
    assert_eq!(plan[&Camera], moves(true, Then::Nothing));
    assert_eq!(plan[&Bluetooth], Route::Reinstall("simctl privacy has no bluetooth service to reset it".into()));
    assert_eq!(plan[&Photos], moves(true, Then::Ask(Answer::Limit)));
    assert_eq!(plan[&Notifications], moves(false, Then::Ask(Answer::Provisional)));
    assert_eq!(plan[&Location], moves(false, Then::Ask(Answer::Deny)));
    assert!(matches!(&plan[&Contacts], Route::NotApplied(why) if why.starts_with("restricted on the device")));
    assert_eq!(plan[&Microphone], moves(true, Then::Ask(Answer::Allow)));
}

fn iphone(device_port: Option<u16>) -> Target {
    Target::Iphone { udid: "U1".into(), bundle: "com.example.app".into(), device_port }
}

#[test]
fn a_real_iphone_goes_forward_from_not_asked_through_the_prompt_and_reinstalls_to_go_back() {
    let now = read(&[
        (Camera, "granted"),
        (Photos, "not-asked"),
        (Location, "not-asked"),
        (Microphone, "not-asked"),
        (Notifications, "not-asked"),
    ]);
    let plan = plan(
        &iphone(Some(7528)),
        &wanted(&[
            (Camera, NotAsked),
            (Photos, Limited),
            (Location, Denied),
            (Microphone, Granted),
            (Notifications, Provisional),
        ]),
        &now,
    );
    assert_eq!(plan[&Camera], Route::Reinstall("a real iPhone has no tool to reset it".into()));
    assert_eq!(plan[&Photos], moves(false, Then::Ask(Answer::Limit)));
    assert_eq!(plan[&Location], moves(false, Then::Ask(Answer::Deny)));
    assert_eq!(plan[&Microphone], moves(false, Then::Ask(Answer::Allow)));
    assert_eq!(plan[&Notifications], moves(false, Then::Ask(Answer::Provisional)));
}

#[test]
fn the_mac_resets_to_not_asked_and_applies_nothing_else() {
    let env =
        env("{ mac = true }", "{ camera = \"not-asked\", location = \"not-asked\", photos = \"granted\" }", "never");
    let target = Target::Mac { bundle: "com.example.app".into() };
    let plan = plan(&target, &env.permissions.value, &Read::default());
    assert_eq!(plan[&Camera], moves(true, Then::Nothing), "not read, so reset every time");
    let not_applied: Vec<(Permission, String)> = plan
        .into_iter()
        .filter_map(|(permission, route)| match route {
            Route::NotApplied(why) => Some((permission, why)),
            _ => None,
        })
        .collect();
    assert_eq!(not_applied, env.will_not_apply(), "the reasons the env gives before setup");
}

#[test]
fn a_permission_only_a_reinstall_reaches_says_whether_it_may() {
    assert_eq!(
        reinstall_reason("a real iPhone has no tool to reset it", &env("{ ios = \"U\" }", "{}", "never")),
        "a real iPhone has no tool to reset it, and reinstall is never"
    );
    let iphone = env("{ ios = \"U\" }", "{}", "if-needed");
    assert_eq!(reinstall_reason("x", &iphone), "x, and a reinstall on a real iPhone needs build");
    let simulator = env("{ simulator = \"iPhone 16\" }", "{}", "if-needed");
    assert_eq!(reinstall_reason("x", &simulator), "x, even after a reinstall");
}

fn lines(commands: Vec<Command>) -> Vec<String> {
    commands.into_iter().map(|(program, args)| format!("{program} {}", args.join(" "))).collect()
}

#[test]
fn android_clears_the_users_flags_before_every_revoke() {
    let mut with_coarse = Read::default();
    with_coarse
        .grants
        .insert("android.permission.ACCESS_COARSE_LOCATION".into(), Grant { granted: true, flags: Vec::new() });
    let pm = "adb -s emulator-5554 shell pm";
    let fine = "com.example.app android.permission.ACCESS_FINE_LOCATION";
    let coarse = "com.example.app android.permission.ACCESS_COARSE_LOCATION";
    assert_eq!(
        lines(reset_commands(&android(34), Location, Then::SetDenied, &with_coarse)),
        [
            format!("{pm} clear-permission-flags {fine} user-set user-fixed"),
            format!("{pm} revoke {fine}"),
            format!("{pm} clear-permission-flags {coarse} user-set user-fixed"),
            format!("{pm} revoke {coarse}"),
            format!("{pm} set-permission-flags {fine} user-set user-fixed"),
            format!("{pm} set-permission-flags {coarse} user-set user-fixed"),
        ]
    );
    let usb = Target::Android { serial: None, package: "com.example.app".into(), api: 32 };
    assert_eq!(
        lines(reset_commands(&usb, Photos, Then::Nothing, &Read::default())),
        [
            "adb shell pm clear-permission-flags com.example.app android.permission.READ_EXTERNAL_STORAGE user-set user-fixed",
            "adb shell pm revoke com.example.app android.permission.READ_EXTERNAL_STORAGE",
        ]
    );
}

#[test]
fn below_api_30_android_revokes_without_flags_and_denies_through_the_prompt() {
    let mut now = read(&[
        (Camera, "granted"),
        (Microphone, "denied"),
        (Location, "not-asked"),
        (Contacts, "denied-once"),
        (Calendar, "granted"),
        (Photos, "granted"),
    ]);
    let grant = |granted, flags: &[&str]| Grant { granted, flags: flags.iter().map(|flag| flag.to_string()).collect() };
    now.grants.insert("android.permission.CAMERA".into(), grant(true, &["USER_SENSITIVE_WHEN_GRANTED"]));
    now.grants.insert("android.permission.RECORD_AUDIO".into(), grant(false, &["USER_FIXED"]));
    now.grants.insert("android.permission.READ_CONTACTS".into(), grant(false, &["USER_SET"]));
    now.grants.insert("android.permission.READ_CALENDAR".into(), grant(true, &["USER_SET"]));
    now.grants.insert("android.permission.READ_EXTERNAL_STORAGE".into(), grant(true, &["USER_FIXED"]));
    let to = |wanted: &[(Permission, State)]| plan(&android(29), &self::wanted(wanted), &now);
    let not_asked = to(&[(Camera, NotAsked), (Microphone, NotAsked), (Contacts, NotAsked), (Calendar, NotAsked)]);
    assert_eq!(not_asked[&Camera], moves(true, Then::Nothing), "a grant the user never answered is revoked");
    let reinstall = Route::Reinstall("Android API 29's pm can't clear the user's answer".into());
    assert_eq!(not_asked[&Microphone], reinstall);
    assert_eq!(not_asked[&Contacts], reinstall);
    assert_eq!(not_asked[&Calendar], reinstall);
    let denied = to(&[(Camera, Denied), (Location, Denied), (Contacts, Denied), (Calendar, Denied), (Photos, Denied)]);
    assert_eq!(denied[&Camera], moves(true, Then::Ask(Answer::DenyTwice)));
    assert_eq!(denied[&Location], moves(false, Then::Ask(Answer::DenyTwice)));
    assert_eq!(denied[&Contacts], moves(false, Then::Ask(Answer::DenyForGood)));
    assert_eq!(denied[&Calendar], moves(true, Then::Ask(Answer::DenyForGood)), "revoked, the prompt offers for good");
    assert_eq!(denied[&Photos], moves(true, Then::Nothing), "revoked, USER_FIXED is denied");
    let granted = to(&[(Microphone, Granted), (Contacts, Granted), (Location, Granted)]);
    assert_eq!(granted[&Microphone], moves(true, Then::Grant), "refused for good, the app can't ask");
    assert_eq!(granted[&Contacts], moves(false, Then::Ask(Answer::Allow)));
    assert_eq!(granted[&Location], moves(false, Then::Ask(Answer::Allow)));
    assert_eq!(plan(&android(30), &self::wanted(&[(Calendar, NotAsked)]), &now)[&Calendar], moves(true, Then::Nothing));

    let pm = "adb -s emulator-5554 shell pm";
    let camera = "com.example.app android.permission.CAMERA";
    assert_eq!(lines(reset_commands(&android(29), Camera, Then::Nothing, &now)), [format!("{pm} revoke {camera}")]);
    assert_eq!(lines(reset_commands(&android(29), Camera, Then::Grant, &now)), [format!("{pm} grant {camera}")]);
    assert_eq!(labels(&android(29), Camera, Answer::Deny)[0], "Deny");
    assert_eq!(labels(&android(29), Camera, Answer::DenyForGood)[0], "Deny & don’t ask again");
}

#[test]
fn ios_and_the_mac_reset_with_their_own_tools() {
    assert_eq!(
        lines(reset_commands(&simulator(), Photos, Then::Ask(Answer::Limit), &Read::default())),
        [format!("xcrun simctl privacy {UDID} reset photos com.example.app")]
    );
    assert_eq!(
        lines(reset_commands(&simulator(), Camera, Then::Nothing, &Read::default())),
        [format!("xcrun simctl privacy {UDID} reset camera com.example.app")]
    );
    assert!(reset_commands(&simulator(), Notifications, Then::Nothing, &Read::default()).is_empty());
    let mac = Target::Mac { bundle: "com.example.app".into() };
    assert_eq!(
        lines(reset_commands(&mac, Contacts, Then::Nothing, &Read::default())),
        ["tccutil reset AddressBook com.example.app"]
    );
    assert!(reset_commands(&iphone(Some(7528)), Camera, Then::Nothing, &Read::default()).is_empty());
}

#[test]
fn each_prompt_is_answered_by_the_labels_its_os_versions_use() {
    assert_eq!(labels(&android(34), Location, Answer::Allow)[0], "While using the app");
    assert_eq!(labels(&android(34), Photos, Answer::Allow), ["Allow all", "Allow"]);
    assert_eq!(labels(&simulator(), Location, Answer::Allow)[0], "Allow While Using App");
    assert_eq!(labels(&simulator(), Camera, Answer::Deny), ["Don't Allow"]);
    assert!(labels(&simulator(), Photos, Answer::Limit).contains(&"Select Photos…"));
    assert!(labels(&simulator(), Photos, Answer::Limit).contains(&"Limit Access…"));
}

/// A phone whose screen goes to its next one at each tap, recording
/// the label tapped.
struct Screens {
    screens: Mutex<Vec<Vec<&'static str>>>,
    tapped: Mutex<Vec<String>>,
}

impl Screens {
    fn of(screens: &[&[&'static str]]) -> Self {
        Self { screens: Mutex::new(screens.iter().map(|screen| screen.to_vec()).collect()), tapped: Mutex::default() }
    }

    fn now(&self) -> Vec<crate::touch::Element> {
        let screens = self.screens.lock().unwrap();
        let shown = screens.first().cloned().unwrap_or_default();
        let frame = |row: usize| slate::tree::Frame { x: 0., y: row as f32 * 50., width: 100., height: 44. };
        shown
            .into_iter()
            .enumerate()
            .map(|(row, label)| crate::touch::Element { label: label.into(), frame: frame(row) })
            .collect()
    }
}

impl crate::touch::Touch for Screens {
    fn name(&self) -> String {
        "phone".into()
    }
    fn units(&self) -> crate::touch::Units {
        crate::touch::Units::Points
    }
    fn screen(&self) -> Result<(u32, u32), String> {
        Ok((402, 874))
    }
    fn tap(&self, _: i32, y: i32, _: u32) -> Result<(), String> {
        let label = self.now()[(y / 50) as usize].label.clone();
        self.tapped.lock().unwrap().push(label);
        self.screens.lock().unwrap().remove(0);
        Ok(())
    }
    fn swipe(&self, _: (i32, i32), _: (i32, i32), _: u64) -> Result<(), String> {
        unreachable!()
    }
    fn key(&self, _: &str) -> Result<(), String> {
        unreachable!()
    }
    fn back(&self) -> Result<(), String> {
        unreachable!()
    }
    fn home(&self) -> Result<(), String> {
        unreachable!()
    }
    fn elements(&self) -> Result<Vec<crate::touch::Element>, String> {
        Ok(self.now())
    }
}

#[test]
fn ios_18s_photos_intro_is_continued_past_to_the_prompt() {
    let intro = ["Privacy for Your Photos", "Continue"];
    let prompt =
        ["“Slate Flutter” Would Like to Access Your Photos", "Limit Access…", "Allow Full Access", "Don't Allow"];
    let phone = Screens::of(&[&intro, &prompt, &[]]);
    let how = answer_prompt(&phone, &iphone(Some(7528)), Photos, Answer::Deny, 1_000, Duration::ZERO).unwrap();
    assert_eq!(how, "Continue on the photos intro, then Don't Allow");
    assert_eq!(*phone.tapped.lock().unwrap(), ["Continue", "Don't Allow"]);

    // Without the intro, the prompt is answered straight away.
    let phone = Screens::of(&[&prompt, &[]]);
    let how = answer_prompt(&phone, &simulator(), Photos, Answer::Limit, 1_000, Duration::ZERO).unwrap();
    assert_eq!(how, "Limit Access…");

    // Another permission's Continue isn't the photos intro.
    let phone = Screens::of(&[&["Continue"]]);
    let missed = answer_prompt(&phone, &iphone(Some(7528)), Camera, Answer::Allow, 0, Duration::ZERO);
    assert!(missed.is_err_and(|why| why.contains("nothing labelled")));
    assert_eq!(*phone.tapped.lock().unwrap(), Vec::<String>::new());
}

/// What a scripted call does besides being recorded.
type Also = Arc<dyn Fn(&[String]) + Send + Sync>;

/// An Android device's permissions as `pm` and the app's request change
/// them, and every `adb` call.
#[derive(Clone, Default)]
struct Device {
    /// Each permission's `granted` and flags.
    grants: Arc<Mutex<BTreeMap<String, (bool, String)>>>,
    calls: Arc<Mutex<Vec<String>>>,
    /// What else a call does, such as `simctl privacy` changing the app's answer.
    also: Option<Also>,
}

impl Device {
    fn with(grants: &[(&str, bool, &str)]) -> Self {
        let device = Device::default();
        for (name, granted, flags) in grants {
            device.set(name, *granted, flags);
        }
        device
    }

    fn set(&self, name: &str, granted: bool, flags: &str) {
        self.grants.lock().unwrap().insert(format!("android.permission.{name}"), (granted, flags.to_owned()));
    }

    fn dumpsys(&self) -> String {
        let mut text = "    User 0: installed=true\n      runtime permissions:\n".to_owned();
        for (name, (granted, flags)) in self.grants.lock().unwrap().iter() {
            text.push_str(&format!("        {name}: granted={granted}, flags=[ {flags} ]\n"));
        }
        text
    }

    /// The calls that change something: no reads.
    fn changes(&self) -> Vec<String> {
        let calls = self.calls.lock().unwrap();
        calls.iter().filter(|call| !call.contains("dumpsys") && !call.contains("getprop")).cloned().collect()
    }
}

impl Tools for Device {
    fn run(&mut self, program: &str, args: &[String], env: &[(String, String)]) -> Result<String, String> {
        let env: Vec<String> = env.iter().map(|(name, value)| format!("{name}={value} ")).collect();
        self.calls.lock().unwrap().push(format!("{}{program} {}", env.concat(), args.join(" ")));
        if let Some(also) = &self.also {
            also(args);
        }
        let pm = args.iter().position(|arg| arg == "pm").map(|at| &args[at + 1..]);
        match pm.map(|pm| (pm[0].as_str(), pm[2].as_str())) {
            Some(("clear-permission-flags", name)) => self.grants.lock().unwrap().get_mut(name).unwrap().1.clear(),
            Some(("revoke", name)) => self.grants.lock().unwrap().get_mut(name).unwrap().0 = false,
            Some(("set-permission-flags", name)) => {
                self.grants.lock().unwrap().get_mut(name).unwrap().1 = "USER_SET|USER_FIXED".into();
            }
            _ => {}
        }
        if args.iter().any(|arg| arg == "dumpsys") {
            return Ok(self.dumpsys());
        }
        if args.iter().any(|arg| arg == "getprop") {
            return Ok("34\n".into());
        }
        if args.iter().any(|arg| arg == "resolve-activity") {
            return Ok("priority=0\ncom.example.app/.MainActivity\n".into());
        }
        Ok(String::new())
    }

    fn start(&mut self, _: &str, _: &[String], _: &[(String, String)], _: &Path) -> Result<u32, String> {
        unreachable!("setup starts nothing")
    }

    fn stop(&mut self, _: u32) {}
}

/// The app's server over `device`: `GET /permissions` from its grants, and
/// `POST /permissions` granting what it's asked for, as the tapped prompt
/// does.
fn android_app(device: &Device) -> Fake {
    let device = device.clone();
    Fake::start(move |request| match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/info") => Reply::json(200, fake::info(&[])),
        ("GET", "/permissions") => {
            let grants = device.grants.lock().unwrap();
            let state = |name: &str| match grants.get(&format!("android.permission.{name}")) {
                Some((true, _)) => "granted",
                _ => "not-granted",
            };
            Reply::json(
                200,
                json!({"permissions": {
                    "camera": {"state": state("CAMERA"), "rationale": false},
                    "microphone": {"state": state("RECORD_AUDIO"), "rationale": false},
                    "contacts": {"state": state("READ_CONTACTS"), "rationale": false},
                    "notifications": {"state": state("POST_NOTIFICATIONS"), "rationale": false}
                }}),
            )
        }
        ("POST", "/permissions") => {
            let asked = request.json()["request"].as_str().unwrap().to_owned();
            assert_eq!(asked, "camera");
            device.set("CAMERA", true, "USER_SET");
            Reply::json(200, json!({"permissions": {"camera": {"state": "granted", "rationale": false}}}))
        }
        _ => Reply::error(404, "no_endpoint", "no such endpoint"),
    })
}

#[test]
fn android_setup_resets_with_pm_relaunches_asks_and_records_what_it_reached() {
    let env = env(
        "{ android = \"emulator-5554\" }",
        "{ camera = \"granted\", microphone = \"denied\", contacts = \"not-asked\", notifications = \"not-asked\" }",
        "never",
    );
    let device = Device::with(&[
        ("CAMERA", false, "USER_SET|USER_FIXED"),
        ("RECORD_AUDIO", false, ""),
        ("READ_CONTACTS", false, ""),
        ("POST_NOTIFICATIONS", true, "USER_SET"),
    ]);
    let app = android_app(&device);
    let (touch, adb) = touches::android();
    let client = Client::new(app.port, TOKEN).with_touch(Arc::new(touch));
    let mut tools = device.clone();
    let link =
        Link::Android { serial: Some("emulator-5554".into()), package: "com.example.app".into(), launched: true };
    let target = Target::of(&link, "com.example.app", &mut tools).unwrap();
    assert_eq!(target, android(34));
    let previous = Record {
        fresh_install: Some(FreshInstall { installed: "2026-12-15T14:01:40Z".into(), reason: None, used_by: None }),
        ..base(&env)
    };
    let mut setup = Setup {
        env: &env,
        target,
        client: &client,
        tools: &mut tools,
        token: TOKEN,
        port: app.port,
        look: &const { BTreeMap::new() },
        settle: Duration::ZERO,
    };
    let record = setup.up(previous.clone()).unwrap();

    let pm = "adb -s emulator-5554 shell pm";
    let package = "com.example.app android.permission";
    assert_eq!(
        device.changes(),
        [
            "adb -s emulator-5554 shell am force-stop com.example.app".to_owned(),
            format!("{pm} clear-permission-flags {package}.CAMERA user-set user-fixed"),
            format!("{pm} revoke {package}.CAMERA"),
            format!("{pm} clear-permission-flags {package}.RECORD_AUDIO user-set user-fixed"),
            format!("{pm} revoke {package}.RECORD_AUDIO"),
            format!("{pm} set-permission-flags {package}.RECORD_AUDIO user-set user-fixed"),
            format!("{pm} clear-permission-flags {package}.POST_NOTIFICATIONS user-set user-fixed"),
            format!("{pm} revoke {package}.POST_NOTIFICATIONS"),
            "adb -s emulator-5554 shell cmd package resolve-activity --brief -c android.intent.category.LAUNCHER \
             com.example.app"
                .to_owned(),
            format!("adb -s emulator-5554 shell am start -W -n com.example.app/.MainActivity --es SLATE_TOKEN {TOKEN}"),
        ],
        "contacts is not-asked already: nothing touches it"
    );
    assert_eq!(touches::inputs(&adb), ["input tap 878 1313"], "the prompt's ALLOW");
    let asked: Vec<String> = app.lines().into_iter().filter(|line| line.starts_with("POST")).collect();
    assert_eq!(asked, [r#"POST /permissions {"request":"camera","timeout":20000}"#]);

    let applied = |permission: Permission| {
        let applied = &record.permissions[&permission];
        (applied.state.as_str(), applied.how.as_str())
    };
    assert_eq!(applied(Camera), ("granted", "pm revoke, app request, tapped Allow"));
    assert_eq!(applied(Microphone), ("denied", "pm set-permission-flags"));
    assert_eq!(applied(Contacts), ("not-asked", "already"));
    assert_eq!(applied(Notifications), ("not-asked", "pm revoke"));
    assert_eq!(record.not_applied, []);
    assert_eq!((record.app.version.as_deref(), record.app.build.as_deref()), (Some("1.2.0"), Some("15")));
    assert_eq!(
        record.fresh_install, previous.fresh_install,
        "setting permissions keeps the rest of the build step's record"
    );
    assert!(
        record.differences(&env, &env.device.value).is_empty(),
        "{:?}",
        record.differences(&env, &env.device.value)
    );

    // The second time, the device is as the record says: nothing changes.
    let calls_before = device.changes().len();
    assert!(setup.unchanged(&record).unwrap());
    let again = setup.up(record.clone()).unwrap();
    assert_eq!(device.changes().len(), calls_before, "{:?}", device.changes());
    assert!(again.permissions.values().all(|applied| applied.how == "already"));
    device.set("CAMERA", false, "USER_SET");
    assert!(!setup.unchanged(&record).unwrap(), "camera was refused once since");
}

#[test]
fn simulator_setup_resets_photos_asks_and_says_what_needs_a_reinstall() {
    let env = env(
        "{ simulator = \"iPhone 16\" }",
        "{ bluetooth = \"not-asked\", photos = \"denied\", notifications = \"provisional\" }",
        "never",
    );
    let states = Arc::new(Mutex::new(json!({
        "bluetooth": {"state": "granted"},
        "photos": {"state": "granted"},
        "notifications": {"state": "not-asked"}
    })));
    let app = {
        let states = states.clone();
        Fake::start(move |request| match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/info") => Reply::json(200, fake::info(&[])),
            ("GET", "/permissions") => Reply::json(200, json!({"permissions": *states.lock().unwrap()})),
            ("POST", "/permissions") => {
                let body = request.json();
                let asked = body["request"].as_str().unwrap();
                let state = if body["provisional"] == json!(true) { "provisional" } else { "denied" };
                states.lock().unwrap()[asked] = json!({"state": state});
                Reply::json(200, json!({"permissions": {asked: {"state": state}}}))
            }
            _ => Reply::error(404, "no_endpoint", "no such endpoint"),
        })
    };
    let also: Also = {
        let states = states.clone();
        Arc::new(move |args: &[String]| {
            if args.iter().any(|arg| arg == "privacy") {
                states.lock().unwrap()["photos"] = json!({"state": "not-asked"});
            }
        })
    };
    let mut tools = Device { also: Some(also), ..Device::default() };
    let calls = tools.calls.clone();
    let (touch, idb) = touches::simulator();
    let client = Client::new(app.port, TOKEN).with_touch(Arc::new(touch));
    let mut setup = Setup {
        env: &env,
        target: simulator(),
        client: &client,
        tools: &mut tools,
        token: TOKEN,
        port: app.port,
        look: &const { BTreeMap::new() },
        settle: Duration::ZERO,
    };
    let record = setup.up(base(&env)).unwrap();

    assert_eq!(
        *calls.lock().unwrap(),
        [
            format!("xcrun simctl terminate {UDID} com.example.app"),
            format!("xcrun simctl privacy {UDID} reset photos com.example.app"),
            format!(
                "SIMCTL_CHILD_SLATE_TOKEN={TOKEN} SIMCTL_CHILD_SLATE_PORT={} xcrun simctl launch \
                 --terminate-running-process {UDID} com.example.app",
                app.port
            ),
        ]
    );
    let taps: Vec<String> = touches::ui(&idb).into_iter().filter(|call| call.starts_with("idb ui tap")).collect();
    assert_eq!(taps, ["idb ui tap 131 492"], "Don’t Allow, and nothing for the provisional ask");
    let asked: Vec<String> = app.lines().into_iter().filter(|line| line.starts_with("POST")).collect();
    assert_eq!(
        asked,
        [
            r#"POST /permissions {"request":"photos","timeout":20000}"#,
            r#"POST /permissions {"request":"notifications","timeout":20000,"provisional":true}"#,
        ]
    );
    assert_eq!(record.permissions[&Photos].how, "simctl privacy reset, app request, tapped Don't Allow");
    assert_eq!(record.permissions[&Notifications].how, "app request");
    assert_eq!(
        record.not_applied,
        [NotApplied {
            permission: Bluetooth,
            wanted: NotAsked,
            state: "granted".into(),
            reason: "simctl privacy has no bluetooth service to reset it, and reinstall is never".into()
        }]
    );
    assert_eq!(
        crate::env::stop_message("setup", &record, &record.differences(&env, &env.device.value)),
        "env setup: not applied, so no test ran:\n  bluetooth: wanted not-asked, is granted: simctl privacy has no \
         bluetooth service to reset it, and reinstall is never"
    );
}

#[test]
fn a_real_iphone_asks_and_taps_the_prompt_and_relaunches_the_app_on_its_port() {
    let env = env("{ ios = \"U1\" }", "{ notifications = \"denied\" }", "never");
    let states = Arc::new(Mutex::new(json!({"notifications": {"state": "not-asked"}})));
    let app = {
        let states = states.clone();
        Fake::start(move |request| match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/info") => Reply::json(200, fake::info(&[])),
            ("GET", "/permissions") => Reply::json(200, json!({"permissions": *states.lock().unwrap()})),
            ("POST", "/permissions") => {
                states.lock().unwrap()["notifications"] = json!({"state": "denied"});
                Reply::json(200, json!({"permissions": {"notifications": {"state": "denied"}}}))
            }
            _ => Reply::error(404, "no_endpoint", "no such endpoint"),
        })
    };
    let (touch, idb) = touches::simulator();
    let client = Client::new(app.port, TOKEN).with_touch(Arc::new(touch));
    let mut tools = Device::default();
    let calls = tools.calls.clone();
    let mut setup = Setup {
        env: &env,
        target: iphone(Some(7528)),
        client: &client,
        tools: &mut tools,
        token: TOKEN,
        port: app.port,
        look: &const { BTreeMap::new() },
        settle: Duration::ZERO,
    };
    let record = setup.up(base(&env)).unwrap();
    assert_eq!(record.permissions[&Notifications].how, "app request, tapped Don't Allow");
    assert_eq!(record.not_applied, []);
    let taps: Vec<String> = touches::ui(&idb).into_iter().filter(|call| call.starts_with("idb ui tap")).collect();
    assert_eq!(taps, ["idb ui tap 131 492"]);
    assert_eq!(*calls.lock().unwrap(), Vec::<String>::new(), "nothing to reset on a phone");

    setup.launch().unwrap();
    let calls = calls.lock().unwrap();
    assert!(
        calls[0].starts_with("xcrun devicectl device process launch --device U1 --terminate-existing -e {")
            && calls[0].contains(r#""SLATE_PORT":"7528""#)
            && calls[0].contains(&format!(r#""SLATE_TOKEN":"{TOKEN}""#))
            && calls[0].ends_with("com.example.app"),
        "{}",
        calls[0]
    );

    setup.target = iphone(None);
    let refused = setup.launch().unwrap_err();
    assert!(refused.message.contains("slate connect again"), "{}", refused.message);
}

#[test]
fn a_prompt_nobody_can_answer_is_not_applied_and_the_app_is_not_asked() {
    let env = env("{ simulator = \"iPhone 16\" }", "{ location = \"granted\" }", "never");
    let app = Fake::start(|request| match request.path.as_str() {
        "/permissions" if request.method == "GET" => {
            Reply::json(200, json!({"permissions": {"location": {"state": "not-asked"}}}))
        }
        "/info" => Reply::json(200, fake::info(&[])),
        _ => unreachable!("{}", request.line()),
    });
    let client = Client::new(app.port, TOKEN);
    let mut tools = Device::default();
    let mut setup = Setup {
        env: &env,
        target: simulator(),
        client: &client,
        tools: &mut tools,
        token: TOKEN,
        port: app.port,
        look: &const { BTreeMap::new() },
        settle: Duration::ZERO,
    };
    let record = setup.up(base(&env)).unwrap();
    assert_eq!(record.not_applied[0].reason, "slate can't answer the OS's prompt on this device");
    assert_eq!(record.not_applied[0].state, "not-asked");
}

#[test]
fn an_app_too_old_for_permissions_stops_setup() {
    let env = env("{ simulator = \"iPhone 16\" }", "{ location = \"granted\" }", "never");
    let app = Fake::start(|_| Reply::error(404, "no_endpoint", "no GET /permissions"));
    let client = Client::new(app.port, TOKEN);
    let mut tools = Device::default();
    let mut setup = Setup {
        env: &env,
        target: simulator(),
        client: &client,
        tools: &mut tools,
        token: TOKEN,
        port: app.port,
        look: &const { BTreeMap::new() },
        settle: Duration::ZERO,
    };
    let stop = setup.up(base(&env)).unwrap_err();
    assert_eq!(stop.code, Code::Config);
    assert!(stop.message.contains("older than environments"), "{}", stop.message);
}

#[test]
fn the_mac_resets_with_tccutil_and_takes_its_word() {
    let env = env("{ mac = true }", "{ camera = \"not-asked\", photos = \"granted\" }", "never");
    let app = Fake::start(|request| match request.path.as_str() {
        "/info" => Reply::json(200, fake::info(&[])),
        _ => unreachable!("the Mac isn't read: {}", request.line()),
    });
    let client = Client::new(app.port, TOKEN);
    let mut tools = Device::default();
    let calls = tools.calls.clone();
    let mut setup = Setup {
        env: &env,
        target: Target::Mac { bundle: "com.example.app".into() },
        client: &client,
        tools: &mut tools,
        token: TOKEN,
        port: app.port,
        look: &const { BTreeMap::new() },
        settle: Duration::ZERO,
    };
    let record = setup.up(base(&env)).unwrap();
    assert_eq!(*calls.lock().unwrap(), ["tccutil reset Camera com.example.app"], "no stop, no relaunch");
    assert_eq!(
        record.permissions[&Camera],
        Applied { wanted: NotAsked, state: "not-asked".into(), how: "tccutil reset".into() }
    );
    assert_eq!(record.not_applied[0].state, "not read");
    assert_eq!(record.not_applied[0].reason, "the Mac reaches not-asked only, through tccutil");
}

#[test]
fn finds_each_wanted_permission_the_app_doesnt_declare() {
    let answer = json!({"permissions": {
        "camera": {"declared": false, "key": "NSCameraUsageDescription", "state": "not-asked"},
        "photos": {"declared": true, "key": "NSPhotoLibraryUsageDescription", "state": "not-asked"},
        "notifications": {"declared": true, "key": null, "state": "not-asked"},
        "contacts": {"declared": false, "key": "NSContactsUsageDescription", "state": "not-asked"},
        "location": {"state": "not-asked"}
    }});
    let wants = wanted(&[(Camera, Granted), (Photos, Denied), (Notifications, Provisional), (Location, Granted)]);
    assert_eq!(
        undeclared(&answer, &wants),
        [Undeclared { permission: Camera, key: "NSCameraUsageDescription".into() }],
        "contacts isn't wanted, and location's answer, from an older slate_flutter, says nothing of it"
    );
}

#[test]
fn names_the_key_to_add_for_each_undeclared_permission() {
    let missing = [
        Undeclared { permission: Camera, key: "NSCameraUsageDescription".into() },
        Undeclared { permission: Photos, key: "NSPhotoLibraryUsageDescription".into() },
    ];
    assert_eq!(
        undeclared_message("first-launch", &simulator(), &missing),
        "env first-launch: the app doesn't declare camera; add NSCameraUsageDescription to ios/Runner/Info.plist\n\
         slate: env first-launch: the app doesn't declare photos; add NSPhotoLibraryUsageDescription to \
         ios/Runner/Info.plist"
    );
    assert_eq!(
        undeclared_message(
            "android-denied",
            &android(34),
            &[Undeclared { permission: Notifications, key: "android.permission.POST_NOTIFICATIONS".into() }]
        ),
        "env android-denied: the app doesn't declare notifications; add <uses-permission \
         android:name=\"android.permission.POST_NOTIFICATIONS\" /> to AndroidManifest.xml"
    );
}

/// An app that declares neither camera nor microphone, and answers
/// nothing but its permissions: a request would fail the test.
fn undeclaring_app(camera: &'static str, microphone: &'static str) -> Fake {
    Fake::start(move |request| match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/permissions") => Reply::json(
            200,
            json!({"permissions": {
                "camera": {"declared": false, "key": camera, "state": "not-granted"},
                "microphone": {"declared": false, "key": microphone, "state": "not-granted"},
                "contacts": {"declared": true, "key": "android.permission.READ_CONTACTS", "state": "granted"}
            }}),
        ),
        _ => unreachable!("nothing but a read before the refusal: {}", request.line()),
    })
}

#[test]
fn an_undeclared_permission_stops_android_setup_before_any_command() {
    let env = env(
        "{ android = \"emulator-5554\" }",
        "{ camera = \"granted\", microphone = \"denied\", contacts = \"not-asked\" }",
        "if-needed",
    );
    let app = undeclaring_app("android.permission.CAMERA", "android.permission.RECORD_AUDIO");
    let (touch, adb) = touches::android();
    let client = Client::new(app.port, TOKEN).with_touch(Arc::new(touch));
    let mut tools = Device::with(&[("READ_CONTACTS", true, "USER_SET")]);
    let calls = tools.calls.clone();
    let mut setup = Setup {
        env: &env,
        target: android(34),
        client: &client,
        tools: &mut tools,
        token: TOKEN,
        port: app.port,
        look: &const { BTreeMap::new() },
        settle: Duration::ZERO,
    };
    let stop = setup.up(base(&env)).unwrap_err();
    assert_eq!(stop.code, Code::Config);
    assert_eq!(
        stop.message,
        "env setup: the app doesn't declare camera; add <uses-permission android:name=\"android.permission.CAMERA\" \
         /> to AndroidManifest.xml\nslate: env setup: the app doesn't declare microphone; add <uses-permission \
         android:name=\"android.permission.RECORD_AUDIO\" /> to AndroidManifest.xml"
    );
    assert_eq!(setup.unchanged(&base(&env)).unwrap_err().message, stop.message, "a matching record doesn't skip it");
    assert!(calls.lock().unwrap().is_empty(), "no dumpsys, pm, stop or launch: {:?}", calls.lock().unwrap());
    assert!(touches::inputs(&adb).is_empty(), "no prompt answered");
    assert_eq!(app.lines(), ["GET /permissions", "GET /permissions"], "the app is never asked");
}

#[test]
fn an_undeclared_permission_stops_simulator_setup_before_any_command() {
    let env = env("{ simulator = \"iPhone 16\" }", "{ camera = \"not-asked\" }", "if-needed");
    let app = undeclaring_app("NSCameraUsageDescription", "NSMicrophoneUsageDescription");
    let client = Client::new(app.port, TOKEN);
    let mut tools = Device::default();
    let calls = tools.calls.clone();
    let mut setup = Setup {
        env: &env,
        target: simulator(),
        client: &client,
        tools: &mut tools,
        token: TOKEN,
        port: app.port,
        look: &const { BTreeMap::new() },
        settle: Duration::ZERO,
    };
    let stop = setup.up(base(&env)).unwrap_err();
    assert_eq!(
        stop.message,
        "env setup: the app doesn't declare camera; add NSCameraUsageDescription to ios/Runner/Info.plist",
        "microphone isn't wanted, so it isn't named"
    );
    assert!(calls.lock().unwrap().is_empty(), "no simctl: {:?}", calls.lock().unwrap());
}
