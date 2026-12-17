//! Steps played through an app's built-in server: `slate act`, `slate tree`,
//! `slate shot` and `slate drive --to`. `docs/protocol.md#how-slate-drive-uses-it`
//! says which endpoint each step goes to.
//!
//! Selectors never go to the server: `slate` reads `GET /tree`, picks the
//! node on the Mac and sends its `ref`, and waits on one by watching the
//! tree's `rev`. Checks don't either: an `expect` reads the tree once and an
//! `until` with a condition reads it each time it changes, checking it on
//! the Mac ([`slate::check`]). A `shows` also reads a fresh `GET /shot`
//! with Vision on the Mac ([`crate::drawn`]), each time it looks.
//! `visible` and `hidden` also look at a shot of the window, to tell
//! whether anything is painted in the node's area ([`judge`]).
//!
//! A server that scrolls only a node a page at a time (`scroll_node` and
//! `show` in `GET /info`, as slate_flutter does) gets a scroll step as pages,
//! played here: see [`scroll_pages`].

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use image::RgbaImage;
use serde_json::{Value, json};
use slate::check::{self, Check, Condition, Miss};
use slate::pixels::Pixels;
use slate::select::Selector;
use slate::steps::{CloseWindow, Edge, POLL, Place, Scroll, Step, Until, WaitWindow};
use slate::tree::{Node, Target, Tree};
use slate::wire::Info;

use crate::client::{Client, Failure, Png};
use crate::connect::{Connection, connections_dir};
use crate::report::{Exit, Problem, SavedKind};
use crate::shoot::to_points;
use crate::touch;
use crate::{ActArgs, ShotArgs, TreeArgs};

/// The steps that aren't act forms, and the command or step to use instead.
const NOT_ACTS: [(&str, &str); 7] = [
    ("wait", "a wait is the client's own sleep; put it in a steps file for slate drive --to"),
    ("until", "use an until step in a steps file for slate drive --to"),
    ("expect", "use an expect step in a steps file for slate drive --to, or check slate tree"),
    ("shot", "use slate shot"),
    ("tree", "use slate tree"),
    ("compare", "use a compare step in a steps file for slate drive --to"),
    ("accessibility", "use slate doctor accessibility, or a check accessibility step in a test"),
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
    send(client, body)?.map_err(Problem::from)
}

/// [`act`], with the server's answer apart from what went wrong before it
/// was asked, so a refusal can be told from a failure.
fn send(client: &Client, body: &Value) -> Result<Result<Value, Failure>, Problem> {
    check_act(body)?;
    let picked = selectors(body)? > 0;
    for attempt in 0..2 {
        let mut sent = body.clone();
        if picked {
            resolve(&mut sent, &client.tree()?.tree())?;
        }
        match client.act(&sent) {
            Err(failure) if picked && attempt == 0 && failure.code() == Some("stale") => continue,
            result => return Ok(result),
        }
    }
    unreachable!("the second attempt returns")
}

/// Plays a gesture through the app, or through the OS when the app can't:
/// it doesn't do the gesture's form at all, or turns it down without
/// running it (see [`touch::falls_back`]). Without OS touches, the app's
/// answer stands.
fn gesture(client: &Client, info: &Info, step: &Step, body: &Value) -> Result<(), Problem> {
    let os = client.touch().filter(|_| touch::can_play(step));
    if let Some(os) = os
        && step.act_form().is_some_and(|form| !info.does(form))
    {
        return touch::play(client, os, step);
    }
    match send(client, body)? {
        Ok(_) => Ok(()),
        Err(failure) => match os {
            Some(os) if touch::falls_back(step, &failure) => touch::play(client, os, step),
            _ => Err(failure.into()),
        },
    }
}

/// Waits for what `until` waits for. A node by id, or by role and label,
/// waits on the server with `POST /wait`; a selector or a condition is
/// checked on the Mac against `GET /tree`, again each time the tree changes
/// and at least every [`POLL`].
pub fn until(client: &Client, until: &Until) -> Result<(), Problem> {
    if until.check().reads_screen() {
        return until_drawn(client, until);
    }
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
        let Err(miss) = judge(client, &until.check(), &answer.tree())? else {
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

/// Waits until the app is idle, `POST /wait` with `idle`: a failure naming
/// what's still busy when it runs out.
pub fn wait_for_idle(client: &Client, timeout: u64) -> Result<(), Problem> {
    client.wait(&json!({ "idle": true, "timeout": timeout })).map(drop).map_err(Problem::from)
}

/// `POST /wait` for a window to open, or with `gone` to close. It's asked
/// of the main window, since the window a block is in may be the one that
/// closes.
pub fn wait_for_window(client: &Client, wait: &WaitWindow) -> Result<(), Problem> {
    client
        .in_main()
        .wait(&serde_json::to_value(wait).map_err(|error| Problem::error(error.to_string()))?)
        .map(drop)
        .map_err(Problem::from)
}

/// `close_window` on the window it names, or with none on the window the
/// client is in.
fn close_window(client: &Client, close: &CloseWindow) -> Result<(), Problem> {
    let client = if close.window.is_some() { client.in_main() } else { client.clone() };
    act(&client, &json!({ "close_window": close })).map(drop)
}

/// Waits for a `shows`: reads the tree and a fresh shot every [`POLL`],
/// since what's drawn can change with the tree the same.
fn until_drawn(client: &Client, until: &Until) -> Result<(), Problem> {
    let deadline = Instant::now() + Duration::from_millis(until.timeout);
    let check = until.check();
    loop {
        let Err(miss) = look(client, &check)? else {
            return Ok(());
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Problem::failure(miss.after(until.timeout)));
        }
        std::thread::sleep(left.min(POLL));
    }
}

/// Checks a node once, against the tree as the server reads it now.
pub fn expect(client: &Client, check: &Check) -> Result<(), Problem> {
    look(client, check)?.map_err(|miss| Problem::failure(miss.to_string()))
}

/// Whether `check` holds now: the tree as the server reads it, and for a
/// `shows`, the text Vision reads in the node's area of a fresh shot. A
/// shot that can't be taken or read is an error, not a miss.
pub fn look(client: &Client, check: &Check) -> Result<Result<(), Miss>, Problem> {
    judge(client, check, &client.tree()?.tree())
}

/// Whether `check` holds in `tree`, read from the server just now. When a
/// shot could change the answer (`visible` that the tree says holds,
/// `hidden` that it says doesn't), takes one and judges again with it, so
/// a node with nothing painted in its area isn't visible. An app that
/// can't take its shot is judged on the tree alone.
pub fn judge(client: &Client, check: &Check, tree: &Tree) -> Result<Result<(), Miss>, Problem> {
    let said = check.evaluate_with(tree, |node| crate::drawn::read(&png(client)?, &node.frame))?;
    if !check.condition.needs_shot(said.is_ok()) {
        return Ok(said);
    }
    let Some(shot) = pixels(client)? else {
        return Ok(said);
    };
    Ok(check.evaluate_in(tree, Some(&shot)))
}

/// The window as [`Pixels`] in points, or `None` when the app can't take
/// its own shot (or its server has no `GET /shot`).
fn pixels(client: &Client) -> Result<Option<Pixels>, Problem> {
    let png = match client.shot() {
        Ok(png) => png,
        Err(failure) if matches!(failure.code(), Some("unsupported" | "no_endpoint")) => return Ok(None),
        Err(failure) => return Err(failure.into()),
    };
    let image = points(png)?;
    let (width, height) = image.dimensions();
    Ok(Pixels::new(width, height, image.into_raw()))
}

/// `GET /shot`, as the server sends it.
fn png(client: &Client) -> Result<Png, Problem> {
    client.shot().map_err(|failure| match failure.code() {
        Some("unsupported") => Problem::error(format!(
            "{failure}: the app can't take its own shot; a GPUI app needs slate's render feature"
        )),
        _ => Problem::from(failure),
    })
}

/// `GET /shot`, scaled from device pixels to points.
pub fn shot(client: &Client) -> Result<RgbaImage, Problem> {
    points(png(client)?)
}

/// A shot's PNG, scaled from device pixels to points.
fn points(png: Png) -> Result<RgbaImage, Problem> {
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
///
/// `touch` says whether the connection can touch the device with the OS. A
/// step `like a finger`, `back` or `home` needs that; with it, a gesture the
/// app doesn't do goes to the OS instead.
pub fn check_form(info: &Info, step: &Step, touch: bool) -> Result<(), Problem> {
    if step.os() {
        if touch {
            return Ok(());
        }
        return Err(Problem::error(format!(
            "{} goes to the phone's OS: it needs a connection made with slate connect --android, --simulator or --ios",
            step.describe()
        )));
    }
    if matches!(step, Step::WaitForWindow(_) | Step::CloseWindow(_)) && !info.windows {
        return Err(Problem::error(format!("{} drives one window, so it can't {}", info.server, step.describe())));
    }
    if let Step::Idle(_) = step
        && !info.idle
    {
        return Err(Problem::error(format!(
            "{} doesn't say when the app is idle, so it can't wait for idle; build the app with a newer {}",
            info.server,
            info.server.split_whitespace().next().unwrap_or("server")
        )));
    }
    let Some(form) = step.act_form() else {
        return Ok(());
    };
    if touch && !info.does(form) && touch::can_play(step) {
        return Ok(());
    }
    if let Step::Scroll(scroll) = step {
        if by_pages(info, scroll) {
            // Its selectors, `until`'s too, are picked here against the tree.
            return Ok(());
        }
        if !info.does(form) && info.does("scroll_node") {
            return Err(Problem::error(format!(
                "{} doesn't scroll at a point; scroll over a node, like scroll #list down 2",
                info.server
            )));
        }
    }
    if !info.does(form) {
        return Err(Problem::error(format!("{} doesn't do {form}; it does {}", info.server, info.act.join(", "))));
    }
    let body = serde_json::to_value(step).map_err(|error| Problem::error(error.to_string()))?;
    selectors(&body).map_err(Problem::error)?;
    Ok(())
}

/// Plays one step through the server, saving its shot, tree or menu bar in
/// `out`. Gives what it saved.
pub fn play_step(client: &Client, info: &Info, step: &Step, out: &Path) -> Result<Vec<(SavedKind, PathBuf)>, Problem> {
    let path = |name: &str, extension: &str| out.join(format!("{name}.{extension}"));
    match step {
        _ if step.os() => {
            let os = client.touch().ok_or_else(|| {
                Problem::error(format!(
                    "{} needs a phone connection made with slate connect --android, --simulator or --ios",
                    step.describe()
                ))
            })?;
            touch::play(client, os, step)?;
        }
        Step::Scroll(scroll) if by_pages(info, scroll) => scroll_pages(client, info, scroll)?,
        Step::Wait(ms) => std::thread::sleep(Duration::from_millis(*ms)),
        Step::Accessibility(check) => crate::doctor::a11y::step(client, check)?,
        Step::Until(wanted) => until(client, wanted)?,
        Step::Idle(idle) => wait_for_idle(client, idle.timeout)?,
        Step::WaitForWindow(wait) => wait_for_window(client, wait)?,
        Step::CloseWindow(close) => close_window(client, close)?,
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
            let played = gesture(client, info, step, &body);
            match step {
                Step::PressAt(_) if played.is_ok() => client.hold(true),
                Step::Release(_) => client.hold(false),
                _ => {}
            }
            played?;
        }
    }
    Ok(Vec::new())
}

/// Lets go of a button a `press_at` left held down, so the app isn't left
/// mid-drag after a test or a drive. Gives a warning when it couldn't.
pub fn let_go(client: &Client) -> Option<String> {
    if !client.held() {
        return None;
    }
    client.hold(false);
    act(client, &json!({ "release": {} }))
        .err()
        .map(|problem| format!("letting go of the button a press left held: {problem}"))
}

/// Whether a scroll plays here as pages over `scroll_node`: the server
/// doesn't take a `scroll` step whole, and the scroll is over a node or
/// until one shows, not at a point.
pub fn by_pages(info: &Info, scroll: &Scroll) -> bool {
    !info.does("scroll") && info.does("scroll_node") && !matches!(scroll.place, Some(Place::Point(_)))
}

/// How long the tree stays the same before a page counts as done: a page
/// animates past the frame the act draws.
const STILL: u64 = 250;

/// The longest a page is given to stop moving.
const SETTLE: Duration = Duration::from_secs(3);

/// A scroll played a page at a time, `{"scroll": {"node": …, "direction": …}}`,
/// for a server that scrolls no other way. `ticks` scroll that many pages,
/// `dx` and `dy` the nearest whole number of the node's pages (at least
/// one), and `to` an edge pages until the node can't scroll that way any
/// more. A scroll `until` a node pages toward it, back the other way once
/// it can't go further, and has the server `show` it once it's in the tree
/// but out of view.
pub fn scroll_pages(client: &Client, info: &Info, scroll: &Scroll) -> Result<(), Problem> {
    if let Some(target) = &scroll.until {
        return scroll_until(client, info, scroll, target);
    }
    let Some(Place::Node { node: over, .. }) = &scroll.place else {
        return Err(Problem::error("a scroll needs a node to scroll over"));
    };
    let answer = client.tree()?;
    let tree = answer.tree();
    let area = tree.find(over).map_err(Problem::failure)?;
    let pages = |by: f32, extent: f32| if extent > 0. { (by.abs() / extent).round().max(1.) as u32 } else { 1 };
    // Each way to go and how many pages; none goes to the edge.
    let moves: Vec<(Way, Option<u32>)> = match (scroll.to, scroll.ticks) {
        (Some(edge), _) => vec![(Way::to(edge), None)],
        (None, Some(ticks)) => vec![(if ticks < 0. { Way::Up } else { Way::Down }, Some(ticks.abs().round() as u32))],
        (None, None) => {
            let mut moves = Vec::new();
            if scroll.dy != 0. {
                moves.push((
                    if scroll.dy < 0. { Way::Up } else { Way::Down },
                    Some(pages(scroll.dy, area.frame.height)),
                ));
            }
            if scroll.dx != 0. {
                moves.push((
                    if scroll.dx < 0. { Way::Left } else { Way::Right },
                    Some(pages(scroll.dx, area.frame.width)),
                ));
            }
            moves
        }
    };
    let started = Instant::now();
    for (way, count) in moves {
        let mut done = 0;
        while count.is_none_or(|count| done < count) {
            let answer = client.tree()?;
            let tree = answer.tree();
            let area = tree.find(over).map_err(Problem::failure)?;
            // One already at that edge is done; one that doesn't scroll at
            // all goes to the server, which says what it can do instead.
            if !area.can(way.action()) && (done > 0 || area.scrolls()) {
                break;
            }
            if count.is_none() && started.elapsed() >= Duration::from_millis(scroll.timeout) {
                let edge = format!("{:?}", scroll.to.unwrap_or(Edge::Bottom)).to_lowercase();
                return Err(Problem::failure(format!(
                    "{} didn't reach its {edge} in {} ms",
                    area.describe(),
                    scroll.timeout
                )));
            }
            page(client, area, way, answer.rev)?;
            done += 1;
        }
    }
    Ok(())
}

/// Pages until `target` shows: see [`scroll_pages`].
fn scroll_until(client: &Client, info: &Info, scroll: &Scroll, target: &Target) -> Result<(), Problem> {
    let started = Instant::now();
    let ahead = Way::of(scroll);
    let mut back = false;
    let mut showed = false;
    loop {
        let answer = client.tree()?;
        let tree = answer.tree();
        let found = if tree.count(target) == 0 { None } else { Some(tree.find(target).map_err(Problem::failure)?) };
        if let Some(node) = found {
            if tree.find_shown(target).is_ok() {
                return Ok(());
            }
            if let (Some(reference), false, true) = (node.node_ref, showed, info.does("show")) {
                showed = true;
                client.act(&json!({ "show": { "ref": reference } }))?;
                settle(client, answer.rev)?;
                continue;
            }
        }
        let area = match (&scroll.place, found) {
            (Some(Place::Node { node: over, .. }), _) => tree.find(over).map_err(Problem::failure)?,
            (_, Some(node)) => area_of(&tree, node).ok_or_else(|| {
                Problem::failure(format!("{} is out of view and isn't in anything that scrolls", node.describe()))
            })?,
            (_, None) => match tree.scroll_areas().as_slice() {
                [area] => area,
                areas => {
                    return Err(Problem::failure(format!(
                        "no node is {} yet, and the window has {} scroll areas: say which to scroll over",
                        target.describe(),
                        areas.len()
                    )));
                }
            },
        };
        let way = match found {
            Some(node) => Way::toward(area, node).unwrap_or(ahead),
            None if back => ahead.back(),
            None => ahead,
        };
        if !area.can(way.action()) {
            if found.is_none() && !back {
                back = true;
                continue;
            }
            return Err(Problem::failure(match found {
                Some(node) => format!("{} is out of view and scrolling doesn't bring it in", node.describe()),
                None => format!("scrolled both ways and no node is {}", target.describe()),
            }));
        }
        if started.elapsed() >= Duration::from_millis(scroll.timeout) {
            return Err(Problem::failure(format!(
                "{} didn't scroll into view in {} ms",
                target.describe(),
                scroll.timeout
            )));
        }
        page(client, area, way, answer.rev)?;
    }
}

/// One page of `area` the `way` given, waiting for it to stop moving.
fn page(client: &Client, area: &Node, way: Way, rev: u64) -> Result<(), Problem> {
    let reference =
        area.node_ref.ok_or_else(|| Problem::error(format!("{} has no ref in the server's tree", area.describe())))?;
    client.act(&json!({ "scroll": { "node": { "ref": reference }, "direction": way.name() } }))?;
    settle(client, rev)
}

/// Waits until the tree has stayed the same for [`STILL`], at most
/// [`SETTLE`].
fn settle(client: &Client, mut rev: u64) -> Result<(), Problem> {
    let deadline = Instant::now() + SETTLE;
    while Instant::now() < deadline {
        match client.wait(&json!({ "changed": rev, "timeout": STILL })) {
            Ok(answer) => match answer["rev"].as_u64() {
                Some(now) => rev = now,
                None => return Ok(()),
            },
            Err(failure) if failure.code() == Some("timeout") => return Ok(()),
            Err(failure) => return Err(failure.into()),
        }
    }
    Ok(())
}

/// The innermost node `node` is in that scrolls. Found by address: a
/// server's tree has no handles for [`Tree::ancestors`].
fn area_of<'t>(tree: &'t Tree, node: &Node) -> Option<&'t Node> {
    fn walk<'t>(nodes: &'t [Node], node: &Node, path: &mut Vec<&'t Node>) -> bool {
        for each in nodes {
            if std::ptr::eq(each, node) {
                return true;
            }
            path.push(each);
            if walk(&each.children, node, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    let mut path = Vec::new();
    walk(&tree.nodes, node, &mut path);
    path.into_iter().rev().find(|each| each.scrolls())
}

/// A way a page goes: the content that comes into view, as `scroll_node`
/// names it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Up,
    Down,
    Left,
    Right,
}

impl Way {
    /// The way a scroll's `dy` or `dx` goes; down when it gives neither.
    fn of(scroll: &Scroll) -> Self {
        match (scroll.dy, scroll.dx) {
            (dy, _) if dy < 0. => Way::Up,
            (dy, _) if dy > 0. => Way::Down,
            (_, dx) if dx < 0. => Way::Left,
            (_, dx) if dx > 0. => Way::Right,
            _ => Way::Down,
        }
    }

    fn to(edge: Edge) -> Self {
        match edge {
            Edge::Top => Way::Up,
            Edge::Bottom => Way::Down,
            Edge::Left => Way::Left,
            Edge::Right => Way::Right,
        }
    }

    /// The way from `area` to a node outside it, if it is.
    fn toward(area: &Node, node: &Node) -> Option<Self> {
        let (x, y) = node.frame.center();
        let frame = area.frame;
        if y > frame.y + frame.height {
            Some(Way::Down)
        } else if y < frame.y {
            Some(Way::Up)
        } else if x > frame.x + frame.width {
            Some(Way::Right)
        } else if x < frame.x {
            Some(Way::Left)
        } else {
            None
        }
    }

    fn back(self) -> Self {
        match self {
            Way::Up => Way::Down,
            Way::Down => Way::Up,
            Way::Left => Way::Right,
            Way::Right => Way::Left,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Way::Up => "up",
            Way::Down => "down",
            Way::Left => "left",
            Way::Right => "right",
        }
    }

    /// The node action a page this way needs: `scroll_down`.
    fn action(self) -> &'static str {
        match self {
            Way::Up => "scroll_up",
            Way::Down => "scroll_down",
            Way::Left => "scroll_left",
            Way::Right => "scroll_right",
        }
    }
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
    let client = connection(&args.to)?;
    // A scroll step to a server that scrolls only by page plays here.
    if form_of(&body) == Ok("scroll") && body["scroll"].get("direction").is_none() {
        let info = client.info().map_err(Problem::from)?;
        let step = slate::steps::parse(&format!("[{body}]")).map_err(Exit::parse)?.remove(0);
        if let Step::Scroll(scroll) = &step
            && by_pages(&info, scroll)
        {
            scroll_pages(&client, &info, scroll)?;
            println!("{{}}");
            return Ok(());
        }
    }
    selectors(&body).map_err(Exit::parse)?;
    let answer = act(&client, &body)?;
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
    fn a_press_and_move_pick_their_nodes_by_ref() {
        let mut body = json!({"press_at": {"node": {"select": "listitem first"}, "at": 10, "modifiers": "alt"}});
        assert_eq!(resolve(&mut body, &tree()).unwrap(), 1);
        assert_eq!(body, json!({"press_at": {"node": {"ref": 51}, "at": 10, "modifiers": "alt"}}));
        let mut body = json!({"move_to": {"node": {"select": "#send"}, "duration": 300}});
        resolve(&mut body, &tree()).unwrap();
        assert_eq!(body, json!({"move_to": {"node": {"ref": 41}, "duration": 300}}));
    }

    #[test]
    fn a_button_left_held_is_let_go_and_only_then() {
        let fake = server(&["press_at", "move_to", "release"]);
        let client = Client::new(fake.port, "t");
        let info = client.info().unwrap();
        assert_eq!(let_go(&client), None);
        play_step(&client, &info, &step(json!({"press_at": {"x": 1, "y": 2}})), Path::new("unused")).unwrap();
        play_step(&client, &info, &step(json!({"move_to": {"x": 5, "y": 2}})), Path::new("unused")).unwrap();
        assert_eq!(let_go(&client), None);
        assert_eq!(let_go(&client), None, "let go once");
        play_step(&client, &info, &step(json!({"press_at": {"x": 1, "y": 2}})), Path::new("unused")).unwrap();
        play_step(&client, &info, &step(json!({"release": {}})), Path::new("unused")).unwrap();
        assert_eq!(let_go(&client), None);
        let acts: Vec<Value> =
            fake.requests().iter().filter(|request| request.line() == "POST /act").map(fake::Request::json).collect();
        assert_eq!(
            acts,
            [
                json!({"press_at": {"x": 1.0, "y": 2.0}}),
                json!({"move_to": {"x": 5.0, "y": 2.0, "moves": 10}}),
                json!({"release": {}}),
                json!({"press_at": {"x": 1.0, "y": 2.0}}),
                json!({"release": {}}),
            ]
        );

        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["press_at", "release"])),
            _ if request.json().get("release").is_some() => Reply::error(500, "gone", "the window is gone"),
            _ => Reply::json(200, json!({})),
        });
        let client = Client::new(fake.port, "t");
        play_step(&client, &info, &step(json!({"press_at": {"x": 1, "y": 2}})), Path::new("unused")).unwrap();
        let warning = let_go(&client).unwrap();
        assert!(warning.contains("the window is gone"), "{warning}");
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
    fn wait_for_idle_waits_on_the_server_and_names_what_is_still_busy() {
        let fake = server(&[]);
        let client = Client::new(fake.port, "t");
        let idle = step(json!({"idle": {"timeout": 3000}}));
        play_step(&client, &Info { idle: true, ..Info::default() }, &idle, Path::new("unused")).unwrap();
        assert_eq!(fake.lines(), [r#"POST /wait {"idle":true,"timeout":3000}"#]);

        let fake = Fake::start(|_| Reply::error(408, "timeout", "still busy after 3000 ms: an animation is running"));
        let client = Client::new(fake.port, "t");
        let problem = wait_for_idle(&client, 3000).unwrap_err();
        assert_eq!(problem, Problem::failure("still busy after 3000 ms: an animation is running (timeout)"));

        let older = Info { server: "slate_flutter 0.1.0".into(), ..Info::default() };
        let problem = check_form(&older, &idle, false).unwrap_err();
        assert!(problem.message.contains("doesn't say when the app is idle"), "{problem}");
        check_form(&Info { idle: true, ..older }, &idle, false).unwrap();
    }

    #[test]
    fn window_waits_and_closes_name_the_window_in_the_body() {
        let fake = Fake::start(|_| Reply::json(200, json!({})));
        let accounts = Client::new(fake.port, "t").in_window("Accounts");
        let info = Info { windows: true, act: vec!["close_window".into()], ..Info::default() };
        let gone = step(json!({"wait_for_window": {"window": "Settings", "gone": true, "timeout": 500}}));
        let close = |window: Value| step(json!({"close_window": window}));
        for step in [&gone, &close(json!({})), &close(json!({"window": "Settings"}))] {
            check_form(&info, step, false).unwrap();
            play_step(&accounts, &info, step, Path::new("unused")).unwrap();
        }
        assert_eq!(
            fake.lines(),
            [
                r#"POST /wait {"window":"Settings","gone":true,"timeout":500}"#,
                r#"POST /act?window=Accounts {"close_window":{}}"#,
                r#"POST /act {"close_window":{"window":"Settings"}}"#,
            ]
        );
        let flutter = Info { server: "slate_flutter 0.1.0".into(), ..Info::default() };
        let problem = check_form(&flutter, &gone, false).unwrap_err();
        assert_eq!(
            problem.message,
            r#"slate_flutter 0.1.0 drives one window, so it can't wait for window "Settings" to close"#
        );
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

    /// A server with the fake tree whose shot, at 3×, is a flat panel with
    /// the Send button (10,20, 100 × 40) drawn on it when `drawn` says so.
    fn shooting(drawn: bool) -> Fake {
        Fake::start(move |request| match request.line().as_str() {
            "GET /tree" => Reply::json(200, fake::tree()),
            "GET /shot" => {
                let image = RgbaImage::from_fn(393 * 3, 852 * 3, |x, y| {
                    let send = (30..330).contains(&x) && (60..180).contains(&y);
                    image::Rgba(if drawn && send { [20, 90, 200, 255] } else { [240, 240, 240, 255] })
                });
                let mut png = Vec::new();
                image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
                Reply { body: png, headers: vec![("Slate-Scale".into(), "3".into())], ..Reply::default() }
            }
            _ => Reply::error(404, "no_endpoint", "no"),
        })
    }

    #[test]
    fn visible_and_hidden_look_at_the_shot_when_the_tree_says_visible() {
        let check =
            |fake: &Fake, json: Value| expect(&Client::new(fake.port, "t"), &serde_json::from_value(json).unwrap());
        let drawn = shooting(true);
        check(&drawn, json!({"node": "send", "is": "visible"})).unwrap();
        assert!(check(&drawn, json!({"node": "send", "is": "hidden"})).is_err());
        assert_eq!(drawn.lines(), ["GET /tree", "GET /shot", "GET /tree", "GET /shot"]);

        let blank = shooting(false);
        let problem = check(&blank, json!({"node": "send", "is": "visible"})).unwrap_err();
        assert_eq!(
            problem.message,
            r#"Button "Send" (id "send") at 10,20 is not painted: its area is one flat colour, the same as around it"#
        );
        check(&blank, json!({"node": "send", "is": "hidden"})).unwrap();

        // A check the tree settles takes no shot.
        let settled = shooting(true);
        check(&settled, json!({"node": "gone", "is": "hidden"})).unwrap();
        check(&settled, json!({"node": "send", "is": "enabled"})).unwrap();
        assert_eq!(settled.lines(), ["GET /tree", "GET /tree"]);
    }

    #[test]
    fn an_app_that_cant_take_its_shot_is_judged_on_the_tree() {
        let fake = server(&[]);
        let client = Client::new(fake.port, "t");
        expect(&client, &serde_json::from_value(json!({"node": "send", "is": "visible"})).unwrap()).unwrap();
        let fake = Fake::start(|request| match request.line().as_str() {
            "GET /tree" => Reply::json(200, fake::tree()),
            _ => Reply::error(501, "unsupported", "no render"),
        });
        let client = Client::new(fake.port, "t");
        expect(&client, &serde_json::from_value(json!({"node": "send", "is": "visible"})).unwrap()).unwrap();
        assert_eq!(fake.lines(), ["GET /tree", "GET /shot"]);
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

    fn scroll(json: Value) -> Step {
        slate::steps::parse(&format!("[{}]", json!({ "scroll": json }))).unwrap().remove(0)
    }

    /// The acts a run sent, without the reads and waits between them.
    fn acts(fake: &Fake) -> Vec<String> {
        fake.lines()
            .into_iter()
            .filter(|line| line.starts_with("POST /act"))
            .map(|line| line[10..].to_owned())
            .collect()
    }

    fn page(way: &str) -> String {
        json!({"scroll": {"direction": way, "node": {"ref": 50}}}).to_string()
    }

    #[test]
    fn a_server_that_scrolls_by_page_gets_a_scroll_as_pages() {
        let fake = fake::paged(50);
        let client = Client::new(fake.port, "t");
        let info = client.info().unwrap();
        let out = Path::new("unused");
        play_step(&client, &info, &scroll(json!({"node": "list", "ticks": 2})), out).unwrap();
        assert_eq!(acts(&fake), [page("down"), page("down")]);

        let fake = fake::paged(50);
        let client = Client::new(fake.port, "t");
        play_step(&client, &info, &scroll(json!({"node": "list", "dy": 450})), out).unwrap();
        assert_eq!(acts(&fake), [page("down"), page("down")], "450 points is two pages of 200, rounded");
        play_step(&client, &info, &scroll(json!({"node": "list", "dy": -10})), out).unwrap();
        assert_eq!(acts(&fake)[2..], [page("up")], "at least a page");

        let fake = fake::paged(8);
        let client = Client::new(fake.port, "t");
        play_step(&client, &info, &scroll(json!({"node": {"select": "#list"}, "to": "bottom"})), out).unwrap();
        assert_eq!(acts(&fake), [page("down")], "a page, then the list can't scroll down");
        play_step(&client, &info, &scroll(json!({"node": "list", "ticks": 3})), out).unwrap();
        assert_eq!(acts(&fake).len(), 1, "already at the bottom: nothing to send");
    }

    #[test]
    fn a_scroll_until_pages_to_the_node_and_shows_it() {
        let fake = fake::paged(50);
        let client = Client::new(fake.port, "t");
        let info = client.info().unwrap();
        let out = Path::new("unused");
        play_step(&client, &info, &scroll(json!({"node": "list", "until": "row-15"})), out).unwrap();
        // Rows 0-4 show, then 5-9, then 10-14 with row 15 built past the edge.
        assert_eq!(acts(&fake), [page("down"), page("down"), json!({"show": {"ref": 115}}).to_string()]);

        let fake = fake::paged(50);
        let client = Client::new(fake.port, "t");
        play_step(&client, &info, &scroll(json!({"until": {"select": "#row-7"}})), out).unwrap();
        assert_eq!(acts(&fake), [page("down")], "the one scroll area, a selector picked here");
        // Row 4 is built above the list's edge; a server without show pages
        // toward it, whatever dy says.
        let no_show: Info = serde_json::from_value(fake::info(&["scroll_node"])).unwrap();
        play_step(&client, &no_show, &scroll(json!({"until": "row-4", "dy": 40})), out).unwrap();
        assert_eq!(acts(&fake)[1..], [page("up")]);
    }

    #[test]
    fn a_scroll_until_a_node_never_there_goes_both_ways_then_fails() {
        let fake = fake::paged(12);
        let client = Client::new(fake.port, "t");
        let info = client.info().unwrap();
        let problem = scroll_pages(
            &client,
            &info,
            &match scroll(json!({"node": "list", "until": "row-99"})) {
                Step::Scroll(scroll) => scroll,
                _ => unreachable!(),
            },
        )
        .unwrap_err();
        assert_eq!(problem, Problem::failure(r#"scrolled both ways and no node is "row-99""#));
        assert_eq!(acts(&fake), [page("down"), page("down"), page("up"), page("up")]);
    }

    #[test]
    fn a_scroll_is_checked_against_what_the_server_does() {
        let flutter: Info = serde_json::from_value(fake::info(&["press", "scroll_node", "show"])).unwrap();
        let gpui: Info = serde_json::from_value(fake::info(&["press", "scroll"])).unwrap();
        let until = scroll(json!({"node": "list", "until": {"select": "#row-9"}}));
        check_form(&flutter, &until, false).unwrap();
        check_form(&flutter, &scroll(json!({"node": "list", "to": "top"})), false).unwrap();
        let problem = check_form(&flutter, &scroll(json!({"x": 1, "y": 2, "dy": 40})), false).unwrap_err();
        assert!(problem.message.contains("doesn't scroll at a point; scroll over a node"), "{problem}");
        check_form(&gpui, &scroll(json!({"x": 1, "y": 2, "dy": 40})), false).unwrap();
        assert!(check_form(&gpui, &until, false).unwrap_err().message.contains("in until"), "the server waits for it");
    }

    fn step(json: Value) -> Step {
        slate::steps::parse(&format!("[{json}]")).unwrap().remove(0)
    }

    /// A Flutter-like server that turns each act down with `code`, and a
    /// client for it with OS touches.
    fn refusing(code: &'static str) -> (Fake, Client, touch::fake::Adb) {
        let fake = Fake::start(move |request| match request.line().as_str() {
            "GET /info" => Reply::json(200, fake::info(&["press", "long_press", "scroll_node"])),
            "GET /tree" => Reply::json(200, fake::tree()),
            "POST /act" => Reply::error(if code == "unsupported" { 501 } else { 422 }, code, "turned down"),
            _ => Reply::error(404, "no_endpoint", "no"),
        });
        let (android, adb) = touch::fake::android();
        let client = Client::new(fake.port, "t").with_touch(std::sync::Arc::new(android));
        (fake, client, adb)
    }

    #[test]
    fn a_gesture_the_app_turns_down_goes_to_the_os() {
        for code in ["unsupported", "no_action", "out_of_view"] {
            let (fake, client, adb) = refusing(code);
            let info = client.info().unwrap();
            play_step(&client, &info, &step(json!({"press": "send"})), Path::new("unused")).unwrap();
            assert_eq!(acts(&fake), [r#"{"press":"send"}"#], "the app was asked first");
            // send's middle, (60, 40) points, three pixels each.
            assert_eq!(touch::fake::inputs(&adb), ["input tap 180 120"], "{code}");
        }
    }

    #[test]
    fn a_gesture_the_app_may_have_run_isnt_sent_again() {
        for code in ["failed", "disabled", "no_node"] {
            let (_fake, client, adb) = refusing(code);
            let info = client.info().unwrap();
            let problem = play_step(&client, &info, &step(json!({"press": "send"})), Path::new("unused")).unwrap_err();
            assert!(problem.message.contains("turned down"), "{problem}");
            assert_eq!(touch::fake::inputs(&adb), Vec::<String>::new(), "{code}");
        }
        // Without OS touches, a refusal stands.
        let (fake, _, _) = refusing("no_action");
        let client = Client::new(fake.port, "t");
        let info = client.info().unwrap();
        let problem = play_step(&client, &info, &step(json!({"press": "send"})), Path::new("unused")).unwrap_err();
        assert!(problem.message.contains("no_action"), "{problem}");
    }

    #[test]
    fn a_gesture_the_app_doesnt_do_and_a_finger_go_straight_to_the_os() {
        let (fake, client, adb) = refusing("unsupported");
        let info = client.info().unwrap();
        let out = Path::new("unused");
        play_step(&client, &info, &step(json!({"click": "inbox"})), out).unwrap();
        play_step(&client, &info, &step(json!({"long_press": {"node": "send", "os": true}})), out).unwrap();
        play_step(&client, &info, &step(json!("home")), out).unwrap();
        assert_eq!(acts(&fake), Vec::<String>::new(), "the app has no click, and the rest asked for a finger");
        assert_eq!(
            touch::fake::inputs(&adb),
            ["input tap 180 360", "input swipe 180 120 180 120 800", "input keyevent KEYCODE_HOME"]
        );
    }

    #[test]
    fn a_finger_or_back_needs_a_phone_connection() {
        let flutter = Info { act: vec!["press".into(), "scroll_node".into()], ..Info::default() };
        let back = step(json!("back"));
        let problem = check_form(&flutter, &back, false).unwrap_err();
        assert!(problem.message.contains("slate connect --android"), "{problem}");
        check_form(&flutter, &back, true).unwrap();
        let tap = step(json!({"click": {"node": "send", "os": true}}));
        assert!(check_form(&flutter, &tap, false).is_err());
        check_form(&flutter, &tap, true).unwrap();
        // A click the app doesn't do goes to the OS when there is one.
        let click = step(json!({"click": "send"}));
        assert!(check_form(&flutter, &click, false).unwrap_err().message.contains("doesn't do click"));
        check_form(&flutter, &click, true).unwrap();
        // A finger can't right click, so that's still the app's to do.
        let right = step(json!({"click": {"node": "send", "button": "right"}}));
        assert!(check_form(&flutter, &right, true).is_err());
        let fake = server(&["press"]);
        let client = Client::new(fake.port, "t");
        let problem = play_step(&client, &client.info().unwrap(), &back, Path::new("unused")).unwrap_err();
        assert!(problem.message.contains("needs a phone connection"), "{problem}");
    }

    #[test]
    fn a_server_that_scrolls_gets_the_step_whole() {
        let fake = server(&["scroll", "scroll_node"]);
        let client = Client::new(fake.port, "t");
        let info = client.info().unwrap();
        play_step(&client, &info, &scroll(json!({"node": "inbox", "until": "row-9"})), Path::new("unused")).unwrap();
        assert_eq!(fake.lines()[1..], [r#"POST /act {"scroll":{"node":"inbox","timeout":10000,"until":"row-9"}}"#]);
    }
}
