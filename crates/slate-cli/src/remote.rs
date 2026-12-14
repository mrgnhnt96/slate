//! Steps played through an app's built-in server: `slate act`, `slate tree`,
//! `slate shot` and `slate drive --to`. `docs/protocol.md#how-slate-drive-uses-it`
//! says which endpoint each step goes to.
//!
//! Selectors never go to the server: `slate` reads `GET /tree`, picks the
//! node on the Mac and sends its `ref`, and waits on one by watching the
//! tree's `rev`. Checks don't either: an `expect` reads the tree once and an
//! `until` with a condition reads it each time it changes, checking it on
//! the Mac ([`slate::check`]).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use image::RgbaImage;
use serde_json::{Value, json};
use slate::check::{self, Check, Condition, Miss};
use slate::select::Selector;
use slate::steps::{POLL, Step, Until};
use slate::tree::{Target, Tree};
use slate::wire::Info;

use crate::client::Client;
use crate::connect::{Connection, connections_dir};
use crate::report::{Exit, Problem, SavedKind};
use crate::shoot::to_points;
use crate::{ActArgs, ShotArgs, TreeArgs};

/// The steps that aren't act forms, and the command or step to use instead.
const NOT_ACTS: [(&str, &str); 6] = [
    ("wait", "a wait is the client's own sleep; put it in a steps file for slate drive --to"),
    ("until", "use an until step in a steps file for slate drive --to"),
    ("expect", "use an expect step in a steps file for slate drive --to, or check slate tree"),
    ("shot", "use slate shot"),
    ("tree", "use slate tree"),
    ("compare", "use a compare step in a steps file for slate drive --to"),
];

/// Swaps each selector target in an act body for the `ref` of the node it
/// picks in `tree`: `{"press": {"select": "row first"}}` becomes
/// `{"press": {"ref": 51}}`, and `{"drag": {"from": {"node": {"select": …}}}}`
/// gets a ref in `from`. Gives how many it swapped.
pub fn resolve(body: &mut Value, tree: &Tree) -> Result<usize, String> {
    swap(body, Some(tree))
}

/// How many selectors an act body has, without a tree. Fails for one where
/// a step waits for a node to show (a scroll's `until`, a choose's
/// `option`), which a ref picked beforehand can't stand for.
pub fn selectors(body: &Value) -> Result<usize, String> {
    swap(&mut body.clone(), None)
}

fn swap(body: &mut Value, tree: Option<&Tree>) -> Result<usize, String> {
    match body.as_object_mut().and_then(|form| form.values_mut().next()) {
        Some(form) => swap_place(form, tree),
        None => Ok(0),
    }
}

/// A target, or an object holding one: under `node`, `from` or `to`, or as
/// its own `select` next to a step's options (`{"select": …, "button": "right"}`).
fn swap_place(value: &mut Value, tree: Option<&Tree>) -> Result<usize, String> {
    let Some(form) = value.as_object_mut() else {
        return Ok(0);
    };
    if let Some(selector) = form.get("select") {
        let text = selector.as_str().ok_or("a selector's \"select\" is text")?.to_owned();
        let selector = Selector::parse(&text).map_err(|error| format!("selector {text:?}: {error}"))?;
        let Some(tree) = tree else {
            return Ok(1);
        };
        let node = tree.find(&Target::Select(selector))?;
        let reference = node.node_ref.ok_or_else(|| format!("{} has no ref in the server's tree", node.describe()))?;
        if form.len() == 1 {
            *value = json!({ "ref": reference });
        } else {
            form.remove("select");
            form.insert("node".into(), json!({ "ref": reference }));
        }
        return Ok(1);
    }
    for waited in ["until", "option"] {
        if form.get(waited).is_some_and(|target| target.get("select").is_some()) {
            return Err(format!(
                "a selector in {waited} can't go to an app's server, which waits for that node itself; \
                 give it by id, or by role and label"
            ));
        }
    }
    let mut swapped = 0;
    for key in ["node", "from", "to"] {
        if let Some(place) = form.get_mut(key) {
            swapped += swap_place(place, tree)?;
        }
    }
    Ok(swapped)
}

/// The key of a one-key act body: `press` for `{"press": "send"}`.
pub fn form_of(body: &Value) -> Result<&str, String> {
    match body.as_object() {
        Some(form) if form.len() == 1 => Ok(form.keys().next().map(String::as_str).unwrap_or_default()),
        _ => Err("an act is a JSON object with one key, such as {\"press\": \"send\"}".into()),
    }
}

/// Whether a body is one act the server can be sent: one key, and not a
/// step that only the client plays.
pub fn check_act(body: &Value) -> Result<(), String> {
    let form = form_of(body)?;
    if let Some((_, instead)) = NOT_ACTS.iter().find(|(step, _)| *step == form) {
        return Err(format!("{form} isn't something the app does: {instead}"));
    }
    Ok(())
}

/// Sends one act, a selector picked against the tree first. A `stale`
/// answer to a picked `ref` reads the tree and picks once more.
pub fn act(client: &Client, body: &Value) -> Result<Value, Problem> {
    check_act(body)?;
    let picked = selectors(body)? > 0;
    for attempt in 0..2 {
        let mut sent = body.clone();
        if picked {
            resolve(&mut sent, &client.tree()?.tree())?;
        }
        match client.act(&sent) {
            Err(failure) if picked && attempt == 0 && failure.code() == Some("stale") => continue,
            result => return result.map_err(Problem::from),
        }
    }
    unreachable!("the second attempt returns")
}

/// Waits for what `until` waits for. A node by id, or by role and label,
/// waits on the server with `POST /wait`; a selector or a condition is
/// checked on the Mac against `GET /tree`, again each time the tree changes
/// and at least every [`POLL`].
pub fn until(client: &Client, until: &Until) -> Result<(), Problem> {
    if until.condition == Condition::Exists && !matches!(until.node, Target::Select(_)) {
        let body = json!({ "node": until.node, "timeout": until.timeout });
        return match client.wait(&body) {
            Ok(_) => Ok(()),
            Err(failure) if failure.code() == Some("timeout") => {
                let nearest =
                    client.tree().map(|answer| check::nearest(&until.node, &answer.tree())).unwrap_or_default();
                let miss = Miss { reason: format!("no node is {}", until.node.describe()), nearest };
                Err(Problem::failure(miss.after(until.timeout)))
            }
            Err(failure) => Err(failure.into()),
        };
    }
    let deadline = Instant::now() + Duration::from_millis(until.timeout);
    loop {
        let answer = client.tree()?;
        let Err(miss) = until.evaluate(&answer.tree()) else {
            return Ok(());
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Problem::failure(miss.after(until.timeout)));
        }
        let look = left.min(POLL).as_millis().max(1) as u64;
        match client.wait(&json!({ "changed": answer.rev, "timeout": look })) {
            Ok(_) => {}
            Err(failure) if failure.code() == Some("timeout") => {}
            Err(failure) => return Err(failure.into()),
        }
    }
}

/// Checks a node once, against the tree as the server reads it now.
pub fn expect(client: &Client, check: &Check) -> Result<(), Problem> {
    check.evaluate(&client.tree()?.tree()).map_err(|miss| Problem::failure(miss.to_string()))
}

/// `GET /shot`, scaled from device pixels to points.
pub fn shot(client: &Client) -> Result<RgbaImage, Problem> {
    let png = client.shot().map_err(|failure| match failure.code() {
        Some("unsupported") => Problem::error(format!(
            "{failure}: the app can't take its own shot; a GPUI app needs slate's render feature"
        )),
        _ => Problem::from(failure),
    })?;
    let image = image::load_from_memory(&png.bytes)
        .map_err(|error| Problem::error(format!("the shot isn't a PNG: {error}")))?;
    let image = image.into_rgba8();
    let scale = png.scale.unwrap_or(1.);
    let points = ((image.width() as f32 / scale).round() as u32, (image.height() as f32 / scale).round() as u32);
    Ok(to_points(image, points))
}

/// Checks before anything plays that the server does a step's act form,
/// and that the step's selectors can be sent as refs. A server that can't
/// play a step can't run the test: that's an error, not a failure.
pub fn check_form(info: &Info, step: &Step) -> Result<(), Problem> {
    let Some(form) = step.act_form() else {
        return Ok(());
    };
    if !info.does(form) {
        return Err(Problem::error(format!("{} doesn't do {form}; it does {}", info.server, info.act.join(", "))));
    }
    let body = serde_json::to_value(step).map_err(|error| Problem::error(error.to_string()))?;
    selectors(&body).map_err(Problem::error)?;
    Ok(())
}

/// Plays one step through the server, saving its shot, tree or menu bar in
/// `out`. Gives what it saved.
pub fn play_step(client: &Client, step: &Step, out: &Path) -> Result<Vec<(SavedKind, PathBuf)>, Problem> {
    let path = |name: &str, extension: &str| out.join(format!("{name}.{extension}"));
    match step {
        Step::Wait(ms) => std::thread::sleep(Duration::from_millis(*ms)),
        Step::Until(wanted) => until(client, wanted)?,
        Step::Expect(check) => expect(client, check)?,
        Step::Shot(name) => {
            let image = shot(client)?;
            let path = path(name, "png");
            image.save_with_format(&path, image::ImageFormat::Png).map_err(|error| written(&error, &path))?;
            return Ok(vec![(SavedKind::Shot, path)]);
        }
        Step::Tree(name) => {
            let tree = client.tree()?.tree();
            let path = path(name, "json");
            tree.write(&path).map_err(|error| written(&error, &path))?;
            return Ok(vec![(SavedKind::Tree, path)]);
        }
        Step::Menus(name) => {
            let answer = act(client, &json!({ "menus": name }))?;
            let path = path(name, "json");
            let text =
                serde_json::to_string_pretty(&answer["menus"]).map_err(|error| Problem::error(error.to_string()))?;
            std::fs::write(&path, text + "\n").map_err(|error| written(&error, &path))?;
            return Ok(vec![(SavedKind::Menus, path)]);
        }
        _ => {
            let body = serde_json::to_value(step).map_err(|error| Problem::error(error.to_string()))?;
            act(client, &body)?;
        }
    }
    Ok(Vec::new())
}

fn written(error: &dyn std::fmt::Display, path: &Path) -> Problem {
    Problem::error(format!("writing {}: {error}", path.display()))
}

/// The client for a saved connection.
pub fn connection(name: &str) -> Result<Client, Exit> {
    let dir = connections_dir().map_err(Exit::config)?;
    Ok(Connection::load(&dir, name).map_err(Exit::connect)?.client())
}

/// `slate tree`.
pub fn tree_command(args: &TreeArgs) -> Result<(), Exit> {
    let tree = connection(&args.to)?.tree().map_err(Problem::from)?.tree();
    if let Some(text) = &args.select {
        let selector = Selector::parse(text).map_err(|error| Exit::parse(error.pointed(text)))?;
        for node in tree.select(&selector) {
            let reference = node.node_ref.map_or("-".into(), |reference| reference.to_string());
            println!("ref {reference}: {}", node.describe());
        }
        return Ok(());
    }
    match &args.out {
        Some(path) => {
            tree.write(path).map_err(|error| Exit::connect(format!("writing {}: {error}", path.display())))?;
            println!("{}", path.display());
        }
        None => println!("{}", serde_json::to_string_pretty(&tree).map_err(|error| Exit::connect(error.to_string()))?),
    }
    Ok(())
}

/// `slate act`.
pub fn act_command(args: &ActArgs) -> Result<(), Exit> {
    let body: Value =
        serde_json::from_str(&args.body).map_err(|error| Exit::parse(format!("the act isn't JSON: {error}")))?;
    check_act(&body).map_err(Exit::parse)?;
    selectors(&body).map_err(Exit::parse)?;
    let answer = act(&connection(&args.to)?, &body)?;
    println!("{answer}");
    Ok(())
}

/// `slate shot`.
pub fn shot_command(args: &ShotArgs) -> Result<(), Exit> {
    let image = shot(&connection(&args.to)?)?;
    let written =
        |error: &dyn std::fmt::Display, path: &Path| Exit::connect(format!("writing {}: {error}", path.display()));
    if let Some(parent) = args.out.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| written(&error, parent))?;
    }
    image.save_with_format(&args.out, image::ImageFormat::Png).map_err(|error| written(&error, &args.out))?;
    println!("{} ({}x{} points)", args.out.display(), image.width(), image.height());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{self, Fake, Reply};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn tree() -> Tree {
        serde_json::from_value::<slate::wire::TreeAnswer>(fake::tree()).unwrap().tree()
    }

    /// A server with the fake tree that does `act` and answers acts with `{}`.
    fn server(act: &'static [&'static str]) -> Fake {
        Fake::start(move |request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(act)),
            "GET /tree" => Reply::json(200, fake::tree()),
            "POST /act" => Reply::json(200, json!({})),
            "POST /wait" => Reply::json(200, json!({"node": {}})),
            _ => Reply::error(404, "no_endpoint", "no"),
        })
    }

    #[test]
    fn a_selector_becomes_the_ref_of_the_node_it_picks() {
        let mut body = json!({"press": {"select": "listitem in #inbox first"}});
        assert_eq!(resolve(&mut body, &tree()).unwrap(), 1);
        assert_eq!(body, json!({"press": {"ref": 51}}));
        let mut body = json!({"click": {"node": {"select": "button \"Send\""}, "count": 2}});
        resolve(&mut body, &tree()).unwrap();
        assert_eq!(body, json!({"click": {"node": {"ref": 41}, "count": 2}}));
        let mut body = json!({"set_text": {"node": {"select": "#send"}, "text": "hi"}});
        resolve(&mut body, &tree()).unwrap();
        assert_eq!(body["set_text"]["node"], json!({"ref": 41}));
        let mut body = json!({"click": {"select": "#send", "button": "right"}});
        resolve(&mut body, &tree()).unwrap();
        assert_eq!(body, json!({"click": {"node": {"ref": 41}, "button": "right"}}));
        let mut body = json!({"drag": {
            "from": {"node": {"select": "listitem first"}, "at": 10},
            "to": {"node": {"select": "#send"}}
        }});
        assert_eq!(resolve(&mut body, &tree()).unwrap(), 2);
        assert_eq!(body["drag"]["from"], json!({"node": {"ref": 51}, "at": 10}));
        assert_eq!(body["drag"]["to"], json!({"node": {"ref": 41}}));
    }

    #[test]
    fn a_selector_for_a_node_a_step_waits_for_stays_on_the_computer() {
        let body = json!({"scroll": {"node": "inbox", "until": {"select": "listitem last"}, "dy": 40}});
        assert!(selectors(&body).unwrap_err().contains("in until"));
        let body = json!({"choose": {"node": {"select": "#send"}, "option": {"select": "menuitem"}}});
        assert!(selectors(&body).unwrap_err().contains("in option"));
        let body = json!({"choose": {"node": {"select": "#send"}, "option": "pear"}});
        assert_eq!(selectors(&body).unwrap(), 1);
    }

    #[test]
    fn other_targets_go_as_they_are() {
        for body in [
            json!({"press": "send"}),
            json!({"focus": {"role": "button"}}),
            json!({"type": "hi"}),
            json!({"set_value": {"node": "volume", "value": {"select": "not a target"}}}),
        ] {
            let mut sent = body.clone();
            assert_eq!(resolve(&mut sent, &tree()).unwrap(), 0);
            assert_eq!(sent, body);
        }
    }

    #[test]
    fn a_selector_that_picks_none_or_many_says_so() {
        let problem = resolve(&mut json!({"press": {"select": "listitem"}}), &tree()).unwrap_err();
        assert!(problem.starts_with("2 nodes are listitem"), "{problem}");
        let problem = resolve(&mut json!({"press": {"select": "#archive"}}), &tree()).unwrap_err();
        assert_eq!(problem, "no node is #archive");
        let problem = resolve(&mut json!({"press": {"select": "button \"Send"}}), &tree()).unwrap_err();
        assert!(problem.contains("(column 8)"), "{problem}");
    }

    #[test]
    fn act_sends_the_picked_ref_and_asks_again_once_when_it_is_stale() {
        let acts = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = acts.clone();
        let fake = Fake::start(move |request| match request.line().as_str() {
            "GET /tree" => Reply::json(200, fake::tree()),
            _ if seen.fetch_add(1, Ordering::SeqCst) == 0 => Reply::error(409, "stale", "old tree"),
            _ => Reply::json(200, json!({"node": {"ref": 51}})),
        });
        let client = Client::new(fake.port, "t");
        let answer = act(&client, &json!({"press": {"select": "listitem first"}})).unwrap();
        assert_eq!(answer["node"]["ref"], 51);
        let lines = fake.lines();
        assert_eq!(
            lines,
            ["GET /tree", r#"POST /act {"press":{"ref":51}}"#, "GET /tree", r#"POST /act {"press":{"ref":51}}"#]
        );
    }

    #[test]
    fn act_passes_server_errors_on_and_refuses_steps_that_are_not_acts() {
        let fake = Fake::start(|_| Reply::error(422, "disabled", "Button \"Send\" is disabled"));
        let client = Client::new(fake.port, "t");
        let problem = act(&client, &json!({"press": "send"})).unwrap_err();
        assert_eq!(problem, Problem::failure("Button \"Send\" is disabled (disabled)"));
        assert!(act(&client, &json!({"shot": "a"})).unwrap_err().message.contains("slate shot"));
        assert!(act(&client, &json!({"press": "a", "focus": "b"})).unwrap_err().message.contains("one key"));
        assert_eq!(fake.requests().len(), 1, "nothing sent for a step that isn't an act");
    }

    #[test]
    fn until_waits_on_the_server_for_ids_and_on_the_tree_for_selectors() {
        let fake = server(&[]);
        let client = Client::new(fake.port, "t");
        until(&client, &Until::exists(Target::Id("send".into()), 900)).unwrap();
        assert_eq!(fake.lines(), [r#"POST /wait {"node":"send","timeout":900}"#]);

        let revs = Mutex::new(vec![12, 13]);
        let fake = Fake::start(move |request| match request.line().as_str() {
            "GET /tree" => {
                let mut tree = fake::tree();
                let rev = revs.lock().unwrap().remove(0);
                tree["rev"] = rev.into();
                if rev == 12 {
                    tree["nodes"][0]["children"][1]["children"] = json!([]);
                }
                Reply::json(200, tree)
            }
            _ => Reply::json(200, json!({"rev": 13})),
        });
        let client = Client::new(fake.port, "t");
        let wanted = Until::exists(Target::Select("listitem in #inbox".parse().unwrap()), 5000);
        until(&client, &wanted).unwrap();
        let lines = fake.lines();
        assert_eq!(lines[0], "GET /tree");
        assert!(lines[1].starts_with(r#"POST /wait {"changed":12,"timeout":"#), "{}", lines[1]);
        assert_eq!(lines[2], "GET /tree");
    }

    #[test]
    fn until_a_selector_gives_up_at_its_timeout() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /tree" => Reply::json(200, fake::tree()),
            _ => Reply::error(408, "timeout", "the tree didn't change"),
        });
        let client = Client::new(fake.port, "t");
        let wanted = Until::exists(Target::Select("#archive".parse().unwrap()), 100);
        let started = Instant::now();
        assert_eq!(until(&client, &wanted).unwrap_err(), Problem::failure("no node is #archive after 100 ms"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn until_a_node_by_id_that_never_shows_names_the_nearest() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /tree" => Reply::json(200, fake::tree()),
            _ => Reply::error(408, "timeout", "no node is \"sned\" after 100 ms"),
        });
        let client = Client::new(fake.port, "t");
        let problem = until(&client, &Until::exists(Target::Id("sned".into()), 100)).unwrap_err();
        assert_eq!(
            problem,
            Problem::failure(r#"no node is "sned" after 100 ms; nearest: Button "Send" (id "send") at 10,20"#)
        );
    }

    #[test]
    fn until_a_condition_checks_the_tree_each_time_it_changes() {
        let revs = Mutex::new(vec![12, 13]);
        let fake = Fake::start(move |request| match request.line().as_str() {
            "GET /tree" => {
                let mut tree = fake::tree();
                let rev = revs.lock().unwrap().remove(0);
                tree["rev"] = rev.into();
                tree["nodes"][0]["children"][0]["enabled"] = (rev == 13).into();
                Reply::json(200, tree)
            }
            _ => Reply::json(200, json!({"rev": 13})),
        });
        let client = Client::new(fake.port, "t");
        let wanted: Until = serde_json::from_value(json!({"node": "send", "is": "enabled"})).unwrap();
        until(&client, &wanted).unwrap();
        let lines = fake.lines();
        assert_eq!(lines[0], "GET /tree");
        assert_eq!(lines[1], r#"POST /wait {"changed":12,"timeout":250}"#);
        assert_eq!(lines[2], "GET /tree");

        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /tree" => Reply::json(200, fake::tree()),
            _ => Reply::error(408, "timeout", "the tree didn't change"),
        });
        let client = Client::new(fake.port, "t");
        let wanted: Until = serde_json::from_value(json!({"node": "send", "is": "disabled", "timeout": 100})).unwrap();
        let problem = until(&client, &wanted).unwrap_err();
        assert_eq!(problem, Problem::failure(r#"Button "Send" (id "send") at 10,20 is enabled after 100 ms"#));
    }

    #[test]
    fn expect_checks_the_tree_once() {
        let fake = server(&[]);
        let client = Client::new(fake.port, "t");
        let check = |json: Value| expect(&client, &serde_json::from_value(json).unwrap());
        check(json!({"node": "send", "text": "Send"})).unwrap();
        check(json!({"node": {"select": "listitem in #inbox"}, "count": 2})).unwrap();
        let problem = check(json!({"node": {"select": "listitem"}, "count": {"at_least": 3}})).unwrap_err();
        assert!(problem.message.starts_with("2 nodes are listitem: ListItem \"Lunch?\""), "{problem}");
        assert_eq!(problem.kind, crate::report::Kind::Failure);
        assert_eq!(fake.lines(), ["GET /tree", "GET /tree", "GET /tree"]);
        assert!(check_act(&json!({"expect": "send"})).unwrap_err().contains("expect step"));
    }

    #[test]
    fn a_shot_is_scaled_to_points() {
        let fake = Fake::start(|_| {
            let mut png = Vec::new();
            let image = RgbaImage::from_pixel(30, 60, image::Rgba([9, 8, 7, 255]));
            image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
            Reply { body: png, headers: vec![("Slate-Scale".into(), "3".into())], ..Reply::default() }
        });
        let image = shot(&Client::new(fake.port, "t")).unwrap();
        assert_eq!(image.dimensions(), (10, 20));
        let fake = Fake::start(|_| Reply::error(501, "unsupported", "no render"));
        let problem = shot(&Client::new(fake.port, "t")).unwrap_err();
        assert_eq!(problem.kind, crate::report::Kind::Error);
        assert!(problem.message.contains("render feature"), "{problem}");
    }
}
