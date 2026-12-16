//! `slate doctor accessibility` and the `check accessibility` step: what a
//! person using VoiceOver or a keyboard runs into on a screen. Controls with
//! no label, controls Tab can't reach, a Tab order that jumps against the
//! reading order, text too faint to read and targets too small to hit.
//! `docs/accessibility-checks.md` says what each one counts.

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use image::RgbaImage;
use serde::Serialize;
use serde_json::json;
use slate::select::Selector;
use slate::steps::Accessibility;
use slate::tree::{Frame, Node, Tree};

use super::{Look, count, is_control, skip_lines};
use crate::client::Client;
use crate::report::{Exit, Problem};

/// WCAG 2.2's smallest target, in points (2.5.8, AA).
const TARGET: f32 = 24.;
/// Contrast normal text needs (1.4.3, AA).
const TEXT: f32 = 4.5;
/// Contrast large text, and a control's own parts, need (1.4.3, 1.4.11).
const LARGE: f32 = 3.;
/// Text this many points tall or more is large: WCAG's 18pt, in CSS pixels.
const LARGE_TEXT: f32 = 24.;
/// The most Tab presses one walk sends.
const MOST_TABS: usize = 300;

/// One of the checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A control VoiceOver has no name to say for.
    Label,
    /// A control Tab never focuses.
    Tab,
    /// Tab going to a control that reads before the one it left.
    Order,
    /// Text, or a control's text or icon, too close to what's behind it.
    Contrast,
    /// A target smaller than 24x24 points with others too close.
    Size,
}

impl Kind {
    const ALL: [Kind; 5] = [Kind::Label, Kind::Tab, Kind::Order, Kind::Contrast, Kind::Size];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Label => "label",
            Kind::Tab => "tab",
            Kind::Order => "order",
            Kind::Contrast => "contrast",
            Kind::Size => "size",
        }
    }

    /// How a finding of it starts, told as text.
    fn told(self) -> &'static str {
        match self {
            Kind::Label => "no label",
            Kind::Tab => "tab can't reach",
            Kind::Order => "tab order",
            Kind::Contrast => "low contrast",
            Kind::Size => "small target",
        }
    }
}

/// Something one check found.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Finding {
    pub check: Kind,
    /// What it is: `Button "Send" #send`.
    pub node: String,
    /// What's wrong.
    pub detail: String,
    /// The screen it was first seen on.
    pub at: String,
    /// For `order`: the node Tab went to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// For `contrast`: the ratio it has and the one it needs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ratio: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs: Option<f32>,
    /// For `size`: its width and height in points.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<[f32; 2]>,
}

impl Finding {
    fn new(check: Kind, node: &Node, detail: impl Into<String>) -> Self {
        Finding {
            check,
            node: what(node),
            detail: detail.into(),
            at: String::new(),
            to: None,
            ratio: None,
            needs: None,
            size: None,
        }
    }

    /// The same finding on another screen.
    fn alike(&self, other: &Finding) -> bool {
        self.check == other.check && self.node == other.node && self.to == other.to
    }

    fn line(&self) -> String {
        let to = self.to.as_ref().map(|to| format!(" → {to}")).unwrap_or_default();
        format!("{}: {}{to}, {}", self.check.told(), self.node, self.detail)
    }
}

/// What a walk over screens found.
#[derive(Debug, Default, Serialize)]
pub struct Findings {
    pub screens: usize,
    /// Screens the app didn't give.
    pub unread: usize,
    pub findings: Vec<Finding>,
    /// How many different nodes the skip file left out of a check.
    pub skipped: usize,
    /// What couldn't be checked, and why.
    pub notes: Vec<String>,
    #[serde(skip)]
    skipped_nodes: BTreeSet<String>,
    /// The controls of each screen Tab has been walked through already.
    #[serde(skip)]
    walked: BTreeSet<String>,
}

/// A line of a skip file: the nodes a selector picks, left out of one
/// check or all of them.
#[derive(Debug)]
pub struct Skip {
    selector: Selector,
    only: Option<Kind>,
}

/// The skips of a skip file: a selector a line, after `contrast:` (or any
/// check's name and a colon) to leave its nodes out of that check only.
pub fn skips(path: &Path) -> Result<Vec<Skip>, Exit> {
    skip_lines(path)?
        .into_iter()
        .map(|(number, line)| {
            let (only, text) = match line.split_once(':') {
                Some((name, rest)) => match Kind::ALL.into_iter().find(|kind| kind.name() == name.trim()) {
                    Some(kind) => (Some(kind), rest.trim()),
                    None => (None, line.as_str()),
                },
                None => (None, line.as_str()),
            };
            let selector = Selector::parse(text)
                .map_err(|error| Exit::parse(format!("{}:{number}: {}", path.display(), error.pointed(text))))?;
            Ok(Skip { selector, only })
        })
        .collect()
}

/// Looks over the screens it's given, as `slate doctor accessibility`.
pub struct Walk {
    skips: Vec<Skip>,
    found: Mutex<Findings>,
}

impl Walk {
    pub fn new(skips: Vec<Skip>) -> Self {
        Self { skips, found: Mutex::default() }
    }

    pub fn found(&self) -> MutexGuard<'_, Findings> {
        self.found.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn take(&self, screen: Screen, at: &str) {
        let mut found = self.found();
        found.screens += 1;
        found.skipped_nodes.extend(screen.skipped);
        found.skipped = found.skipped_nodes.len();
        for note in screen.notes {
            if !found.notes.contains(&note) {
                found.notes.push(note);
            }
        }
        for mut finding in screen.findings {
            if !found.findings.iter().any(|other| other.alike(&finding)) {
                finding.at = at.to_owned();
                found.findings.push(finding);
            }
        }
    }
}

impl Look for Walk {
    fn see(&self, client: &Client, at: &str) {
        let Ok(answer) = client.tree() else {
            self.found().unread += 1;
            return;
        };
        let tree = answer.tree();
        // A screen's Tab walk is the same each time it shows, so it's done once.
        let controls = signature(&tree);
        let tab = !self.found().walked.contains(&controls);
        let screen = check(client, &tree, &self.skips, tab);
        if screen.walked {
            self.found().walked.insert(controls);
        }
        self.take(screen, at);
    }
}

/// What one screen showed.
#[derive(Debug, Default)]
pub struct Screen {
    pub findings: Vec<Finding>,
    pub skipped: BTreeSet<String>,
    pub notes: Vec<String>,
    /// Whether Tab was walked through it.
    walked: bool,
}

/// Checks the screen `tree` is of: from the tree, its picture, and, when
/// `tab` says so, by pressing Tab through it.
pub fn check(client: &Client, tree: &Tree, skips: &[Skip], tab: bool) -> Screen {
    let items = Items::new(tree, skips);
    let mut screen = Screen::default();
    screen.findings.extend(labels(&items));
    screen.findings.extend(sizes(&items));
    match client.shot().map_err(|failure| failure.to_string()).and_then(|png| picture(&png.bytes, png.scale)) {
        Ok((image, scale)) => screen.findings.extend(contrasts(&items, &image, scale)),
        Err(why) => screen.notes.push(format!("contrast wasn't checked: no picture of the window ({why})")),
    }
    if tab {
        match tab_walk(client, tree) {
            Ok(visited) => {
                screen.walked = true;
                screen.findings.extend(reach(&items, &visited));
                screen.findings.extend(order(&items, &visited));
            }
            Err(why) => screen.notes.push(format!("tab and order weren't checked: {why}")),
        }
    }
    screen.skipped = items.skipped();
    screen
}

/// The `check accessibility` step: fails with what it finds on the screen.
/// Its skip file is named as the test runner sends it, from the test file's
/// folder.
pub fn step(client: &Client, step: &Accessibility) -> Result<(), Problem> {
    let skips = match &step.skip {
        Some(skip) => skips(Path::new(skip)).map_err(|exit| Problem::error(exit.message))?,
        None => Vec::new(),
    };
    let tree = client.tree()?.tree();
    let screen = check(client, &tree, &skips, true);
    if screen.findings.is_empty() {
        return Ok(());
    }
    let mut message = count(screen.findings.len(), "accessibility finding", "accessibility findings");
    for finding in &screen.findings {
        message.push_str("\n  ");
        message.push_str(&finding.line());
    }
    for note in &screen.notes {
        message.push_str(&format!("\n  ({note})"));
    }
    Err(Problem::failure(message))
}

/// Tells what was found as text.
pub fn tell(found: &Findings, out: &mut impl Write) -> std::io::Result<()> {
    for finding in &found.findings {
        writeln!(out, "{}, {}", finding.line(), finding.at)?;
    }
    for note in &found.notes {
        writeln!(out, "note: {note}")?;
    }
    let counts: Vec<String> = Kind::ALL
        .into_iter()
        .filter_map(|kind| {
            let many = found.findings.iter().filter(|finding| finding.check == kind).count();
            (many > 0).then(|| format!("{many} {}", kind.told()))
        })
        .collect();

    let mut notes = vec![format!("{} checked", count(found.screens, "screen", "screens"))];
    if found.unread > 0 {
        notes.push(format!("{} not read", found.unread));
    }
    if found.skipped > 0 {
        notes.push(format!("{} skipped", count(found.skipped, "node", "nodes")));
    }
    let findings = count(found.findings.len(), "finding", "findings");
    match counts.is_empty() {
        true => writeln!(out, "{findings} ({})", notes.join(", ")),
        false => writeln!(out, "{findings}: {} ({})", counts.join(", "), notes.join(", ")),
    }
}

/// The shown nodes of a tree in reading order, the order VoiceOver reads
/// them, each with its parent and what the skip file leaves out of it.
struct Items<'a> {
    items: Vec<Item<'a>>,
}

struct Item<'a> {
    node: &'a Node,
    parent: Option<usize>,
    /// The checks the skip file leaves it out of.
    skip: Vec<Kind>,
    /// Whether it's behind the dialog in front, which dims it and keeps it
    /// from the keyboard until the dialog closes.
    behind: bool,
}

impl<'a> Items<'a> {
    fn new(tree: &'a Tree, skips: &[Skip]) -> Self {
        let mut items = Vec::new();
        flatten(&tree.nodes, None, &mut items);
        for skip in skips {
            for picked in skip.selector.select(tree) {
                if let Some(item) = items.iter_mut().find(|item| std::ptr::eq(item.node, picked)) {
                    match skip.only {
                        Some(kind) => item.skip.push(kind),
                        None => item.skip.extend(Kind::ALL),
                    }
                }
            }
        }
        let mut items = Self { items };
        // What's behind a dialog is checked on the screens it's in front on.
        if let Some(dialog) = items.items.iter().rposition(|item| role(item.node) == "dialog") {
            for index in 1..items.items.len() {
                let behind = !items.within(index, dialog) && !items.within(dialog, index);
                items.items[index].behind = behind;
            }
        }
        items
    }

    /// The nodes the skip file left out of a check.
    fn skipped(&self) -> BTreeSet<String> {
        self.items.iter().filter(|item| !item.skip.is_empty()).map(|item| key(item.node)).collect()
    }

    /// The items a check looks at, by index.
    fn checked(&self, kind: Kind) -> impl Iterator<Item = (usize, &Item<'a>)> {
        self.items.iter().enumerate().filter(move |(_, item)| !item.behind && !item.skip.contains(&kind))
    }

    /// Whether `inner` is `outer` or inside it.
    fn within(&self, inner: usize, outer: usize) -> bool {
        let mut at = Some(inner);
        while let Some(index) = at {
            if index == outer {
                return true;
            }
            at = self.items[index].parent;
        }
        false
    }

    /// The part of a node's frame inside the lists and scroll areas it's in,
    /// which is all of it that can show: a row half out of its list shows
    /// only its top half, and its frame's bottom half is the list's border
    /// or whatever is under the list.
    fn shown_part(&self, index: usize) -> Frame {
        let mut frame = self.items[index].node.frame;
        let mut at = self.items[index].parent;
        while let Some(outer) = at {
            let node = self.items[outer].node;
            if (is_composite(node) || node.scrolls()) && node.frame.width > 0. && node.frame.height > 0. {
                frame = frame.intersect(&node.frame);
            }
            at = self.items[outer].parent;
        }
        frame
    }

    fn by_key(&self, wanted: &str) -> Option<usize> {
        self.items.iter().position(|item| key(item.node) == wanted)
    }
}

fn flatten<'a>(nodes: &'a [Node], parent: Option<usize>, into: &mut Vec<Item<'a>>) {
    for node in nodes.iter().filter(|node| !node.hidden) {
        into.push(Item { node, parent, skip: Vec::new(), behind: false });
        let index = into.len() - 1;
        flatten(&node.children, Some(index), into);
    }
}

/// A node told the way a finding names it: `Button "Send" #send`.
fn what(node: &Node) -> String {
    let mut what = node.role.clone();
    if let Some(label) = node.label.as_deref().filter(|label| !label.trim().is_empty()) {
        what.push_str(&format!(" {label:?}"));
    }
    if let Some(id) = node.id.as_deref().filter(|id| !id.is_empty()) {
        what.push_str(&format!(" #{id}"));
    }
    what
}

/// A node as it stays from one read of the tree to the next: its id, or
/// what it is and where.
fn key(node: &Node) -> String {
    match node.id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => format!("#{id}"),
        None => format!(
            "{} {:?} {},{} {}x{}",
            node.role,
            node.label.as_deref().unwrap_or(""),
            node.frame.x.round(),
            node.frame.y.round(),
            node.frame.width.round(),
            node.frame.height.round()
        ),
    }
}

/// The controls a screen has, to tell one screen from another.
fn signature(tree: &Tree) -> String {
    let items = Items::new(tree, &[]);
    items.items.iter().filter(|item| is_control(item.node)).map(|item| key(item.node)).collect::<Vec<_>>().join("\n")
}

/// A role in lower case, without `AX` and anything but letters and digits.
fn role(node: &Node) -> String {
    let role: String = node.role.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    role.strip_prefix("ax").map(str::to_owned).unwrap_or(role)
}

/// Whether it's a node of text.
fn is_text(node: &Node) -> bool {
    node.mac_role.eq_ignore_ascii_case("StaticText")
        || matches!(role(node).as_str(), "label" | "statictext" | "text" | "heading" | "paragraph")
}

fn is_field(node: &Node) -> bool {
    matches!(
        role(node).as_str(),
        "textinput" | "textfield" | "searchinput" | "multilinetextinput" | "passwordinput" | "textarea"
    )
}

/// Whether it's a control Tab is meant to reach: menu items are moved
/// through with the arrow keys once their menu is open.
fn takes_tab(node: &Node) -> bool {
    is_control(node) && node.enabled && !role(node).starts_with("menuitem")
}

/// Whether a control in it is reached by the arrow keys once it has the
/// focus: a list's rows, a tab bar's tabs.
fn is_composite(node: &Node) -> bool {
    matches!(
        role(node).as_str(),
        "list"
            | "listbox"
            | "table"
            | "grid"
            | "tree"
            | "treegrid"
            | "outline"
            | "tablist"
            | "radiogroup"
            | "menu"
            | "menubar"
            | "toolbar"
    )
}

fn has_text(node: &Node) -> bool {
    node.label.as_deref().is_some_and(|label| !label.trim().is_empty())
        || node.children.iter().filter(|child| !child.hidden).any(has_text)
}

/// Controls VoiceOver has nothing to say for but their role.
fn labels(items: &Items) -> Vec<Finding> {
    items
        .checked(Kind::Label)
        .filter(|(_, item)| is_control(item.node) && !has_text(item.node))
        .map(|(_, item)| Finding::new(Kind::Label, item.node, "VoiceOver says only what it is, not what it does"))
        .collect()
}

/// Targets under 24x24 points, unless a 24-point circle on each has room
/// around it (WCAG 2.5.8's spacing exception).
fn sizes(items: &Items) -> Vec<Finding> {
    let targets: Vec<usize> = items
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            let node = item.node;
            is_control(node) && node.enabled && !node.clipped && node.frame.width > 0. && node.frame.height > 0.
        })
        .map(|(index, _)| index)
        .collect();
    let small = |index: usize| {
        let frame = items.items[index].node.frame;
        frame.width < TARGET - 0.01 || frame.height < TARGET - 0.01
    };
    let mut found = Vec::new();
    for (index, item) in items.checked(Kind::Size) {
        if !targets.contains(&index) || !small(index) {
            continue;
        }
        let center = item.node.frame.center();
        let crowded = targets.iter().copied().filter(|other| *other != index).find(|&other| {
            if items.within(index, other) || items.within(other, index) {
                return false;
            }
            let frame = items.items[other].node.frame;
            if small(other) {
                distance(center, frame.center()) < TARGET
            } else {
                to_frame(center, &frame) < TARGET / 2.
            }
        });
        if let Some(other) = crowded {
            let frame = item.node.frame;
            let mut finding = Finding::new(
                Kind::Size,
                item.node,
                format!(
                    "{}x{} points, needs 24x24 or room around it ({} is too close)",
                    frame.width.round(),
                    frame.height.round(),
                    what(items.items[other].node)
                ),
            );
            finding.size = Some([frame.width, frame.height]);
            found.push(finding);
        }
    }
    found
}

fn distance((x, y): (f32, f32), (other_x, other_y): (f32, f32)) -> f32 {
    (x - other_x).hypot(y - other_y)
}

/// How far a point is from a frame, 0 inside it.
fn to_frame((x, y): (f32, f32), frame: &Frame) -> f32 {
    let dx = (frame.x - x).max(x - (frame.x + frame.width)).max(0.);
    let dy = (frame.y - y).max(y - (frame.y + frame.height)).max(0.);
    dx.hypot(dy)
}

/// Presses Tab through the window from where the focus is, reading which
/// node has it after each press, until it comes back round, stays put or
/// goes nowhere. Gives the nodes it went to, in turn, then puts the focus
/// back where it was when it can.
fn tab_walk(client: &Client, tree: &Tree) -> Result<Vec<String>, String> {
    let controls = Items::new(tree, &[]).items.iter().filter(|item| takes_tab(item.node)).count();
    if controls == 0 {
        return Ok(Vec::new());
    }
    let started = focused(tree).map(key);
    // A field that takes Tab as text: the first press shows it.
    let field = focused(tree).filter(|node| takes_text(node));
    let presses = (controls * 2 + 4).min(MOST_TABS);
    let mut visited: Vec<String> = Vec::new();
    let mut nowhere = 0;
    for press in 0..presses {
        client.act(&json!({ "key": "tab" })).map_err(|failure| match failure.code() {
            Some("unsupported") => "this app doesn't take key presses".to_owned(),
            _ => format!("pressing Tab: {failure}"),
        })?;
        let now = client.tree().map_err(|failure| format!("reading the tree: {failure}"))?.tree();
        if let Some(field) = field.filter(|_| press == 0) {
            let typed = focused(&now).filter(|node| key(node) == key(field) && node.value != field.value);
            if let Some(typed) = typed {
                let undo = match typed.node_ref.filter(|_| typed.actions.iter().any(|a| a == "set_text")) {
                    Some(node_ref) => {
                        let text = field.value.clone().unwrap_or_default();
                        json!({ "set_text": { "node": { "ref": node_ref }, "text": text } })
                    }
                    None => json!({ "key": "backspace" }),
                };
                let _ = client.act(&undo);
                return Err(format!("Tab types into {}, which has the focus", what(field)));
            }
        }
        match focused(&now).map(key) {
            None => {
                nowhere += 1;
                if visited.is_empty() && nowhere >= 3 {
                    break;
                }
            }
            Some(at) if visited.contains(&at) => break,
            Some(at) => visited.push(at),
        }
    }
    if let Some(started) = started {
        put_back(client, &started);
    }
    Ok(visited)
}

/// Whether a node is a field that may take Tab as text.
fn takes_text(node: &Node) -> bool {
    node.role.ends_with("TextInput")
        || matches!(node.role.as_str(), "SearchInput" | "ComboBox")
        || node.actions.iter().any(|a| a == "set_text")
}

/// Focuses the node `wanted` is the key of again.
fn put_back(client: &Client, wanted: &str) {
    let Ok(answer) = client.tree() else { return };
    let tree = answer.tree();
    let items = Items::new(&tree, &[]);
    let node = items.by_key(wanted).map(|index| items.items[index].node);
    if let Some(node_ref) =
        node.filter(|node| !node.focused && node.actions.iter().any(|a| a == "focus")).and_then(|node| node.node_ref)
    {
        let _ = client.act(&json!({ "focus": { "ref": node_ref } }));
    }
}

/// The node with the keyboard focus: the innermost shown one marked so.
fn focused(tree: &Tree) -> Option<&Node> {
    Items::new(tree, &[]).items.iter().rev().find(|item| item.node.focused).map(|item| item.node)
}

/// Controls none of the nodes Tab went to were, or were in, or held as a
/// list holds its rows.
fn reach(items: &Items, visited: &[String]) -> Vec<Finding> {
    let reached: Vec<usize> = visited.iter().filter_map(|key| items.by_key(key)).collect();
    let wanted: Vec<(usize, &Item)> =
        items.checked(Kind::Tab).filter(|(_, item)| takes_tab(item.node) && !item.node.clipped).collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    if visited.is_empty() {
        let window = &items.items[0];
        let mut finding = Finding::new(
            Kind::Tab,
            window.node,
            format!(
                "Tab focuses nothing: none of its {} reaches the keyboard",
                count(wanted.len(), "control", "controls")
            ),
        );
        finding.node = "the window".into();
        return vec![finding];
    }
    wanted
        .into_iter()
        .filter(|(index, _)| {
            !reached
                .iter()
                .any(|&at| items.within(at, *index) || (items.within(*index, at) && is_composite(items.items[at].node)))
        })
        .map(|(_, item)| Finding::new(Kind::Tab, item.node, "Tab never focuses it"))
        .collect()
}

/// Where Tab goes to a node that reads before the one it left, the walk
/// taken round from the node that reads first.
fn order(items: &Items, visited: &[String]) -> Vec<Finding> {
    let mut path: Vec<usize> = visited.iter().filter_map(|key| items.by_key(key)).collect();
    let Some(first) = path.iter().enumerate().min_by_key(|(_, index)| **index).map(|(at, _)| at) else {
        return Vec::new();
    };
    path.rotate_left(first);
    path.windows(2)
        .filter(|pair| pair[1] < pair[0])
        .filter(|pair| pair.iter().all(|index| !items.items[*index].skip.contains(&Kind::Order)))
        .map(|pair| {
            let mut finding =
                Finding::new(Kind::Order, items.items[pair[0]].node, "the one Tab goes to next reads before it");
            finding.to = Some(what(items.items[pair[1]].node));
            finding
        })
        .collect()
}

/// A PNG from the app as an image, with its pixels per point.
fn picture(bytes: &[u8], scale: Option<f32>) -> Result<(RgbaImage, f32), String> {
    let image = image::load_from_memory(bytes).map_err(|error| format!("reading the shot: {error}"))?.into_rgba8();
    Ok((image, scale.unwrap_or(1.)))
}

/// Text, and controls drawn with no text node of their own, whose ink is
/// too close to what's behind it.
fn contrasts(items: &Items, image: &RgbaImage, scale: f32) -> Vec<Finding> {
    let mut found = Vec::new();
    for (index, item) in items.checked(Kind::Contrast) {
        let node = item.node;
        if !node.enabled || node.clipped {
            continue;
        }
        let shown = |text: &Option<String>| text.as_deref().is_some_and(|text| !text.trim().is_empty());
        // How far in from its frame to look, past a field's or button's border.
        let (inset, control) = if is_text(node) && shown(&node.label) {
            (0., false)
        } else if is_field(node) && shown(&node.value) {
            (3., false)
        } else if is_control(node) && node.children.iter().all(|child| child.hidden) && has_text(node) {
            (2., true)
        } else {
            continue;
        };
        let Some(ink) = measure(image, &items.shown_part(index), scale, inset) else {
            continue;
        };
        let large = control || ink.height / scale / 0.85 >= LARGE_TEXT;
        let needs = if large { LARGE } else { TEXT };
        if ink.ratio < needs {
            let shown_ratio = (ink.ratio * 100.).floor() / 100.;
            let what = if control { "its text or icon" } else { "text" };
            let mut finding = Finding::new(
                Kind::Contrast,
                node,
                format!("{shown_ratio:.2}:1, needs {needs}:1: {what} {} on {}", hex(ink.text), hex(ink.background)),
            );
            finding.ratio = Some(shown_ratio);
            finding.needs = Some(needs);
            found.push(finding);
        }
    }
    found
}

/// What's drawn in a frame: the colour behind it, the colour of its ink
/// and the contrast between them, and how tall its tallest line of ink is
/// in pixels.
#[derive(Debug, PartialEq)]
struct Ink {
    background: [u8; 3],
    text: [u8; 3],
    ratio: f32,
    height: f32,
}

fn measure(image: &RgbaImage, frame: &Frame, scale: f32, inset: f32) -> Option<Ink> {
    let left = ((frame.x + inset) * scale).floor().max(0.) as u32;
    let top = ((frame.y + inset) * scale).floor().max(0.) as u32;
    let right = (((frame.x + frame.width - inset) * scale).ceil() as u32).min(image.width());
    let bottom = (((frame.y + frame.height - inset) * scale).ceil() as u32).min(image.height());
    if right <= left + 1 || bottom <= top + 1 {
        return None;
    }
    // The colour most of it is, in buckets of 8 a channel, is what's behind.
    let mut buckets: HashMap<[u8; 3], (u32, [u32; 3])> = HashMap::new();
    for y in top..bottom {
        for x in left..right {
            let [r, g, b, _] = image.get_pixel(x, y).0;
            let bucket = buckets.entry([r >> 3, g >> 3, b >> 3]).or_default();
            bucket.0 += 1;
            bucket.1[0] += u32::from(r);
            bucket.1[1] += u32::from(g);
            bucket.1[2] += u32::from(b);
        }
    }
    let (_, (most, sums)) = buckets.into_iter().max_by_key(|(bucket, (count, _))| (*count, *bucket))?;
    let background = sums.map(|sum| u8::try_from(sum / most).unwrap_or(u8::MAX));
    let behind = luminance(background);
    let edge = outline(image, (left, top, right, bottom), behind, scale.ceil() as u32);
    let width = right - left;
    // Ink is whatever stands out from it at all; its edges are blended.
    let mut ink: Vec<(f32, [u8; 3])> = Vec::new();
    let mut rows: Vec<bool> = Vec::new();
    for y in top..bottom {
        let mut any = false;
        for x in left..right {
            if edge[((y - top) * width + (x - left)) as usize] {
                continue;
            }
            let [r, g, b, _] = image.get_pixel(x, y).0;
            let ratio = contrast(luminance([r, g, b]), behind);
            if ratio >= 1.1 {
                ink.push((ratio, [r, g, b]));
                any = true;
            }
        }
        rows.push(any);
    }
    if ink.len() < 3 {
        return None;
    }
    // The middle of a glyph is the text's own colour: take the ink near the
    // top of the contrast, past the blended edges, short of a stray pixel.
    ink.sort_by(|one, other| one.0.total_cmp(&other.0));
    let (ratio, text) = ink[(ink.len() - 1) * 9 / 10];
    let height = rows.split(|row| !row).map(<[bool]>::len).max().unwrap_or(0) as f32;
    Some(Ink { background, text, ratio, height })
}

/// The pixels of a frame that are its outline, not its text: ink joined to
/// a corner of the frame through pixels of about the corner's colour, such
/// as what's behind a rounded node's corners or a border around it, and
/// `blend` pixels round that, where it blends into the colour behind.
fn outline(image: &RgbaImage, (left, top, right, bottom): (u32, u32, u32, u32), behind: f32, blend: u32) -> Vec<bool> {
    let (width, height) = (right - left, bottom - top);
    let at = |x: u32, y: u32| (y * width + x) as usize;
    let colour = |x: u32, y: u32| {
        let [r, g, b, _] = image.get_pixel(left + x, top + y).0;
        [r, g, b]
    };
    let mut edge = vec![false; (width * height) as usize];
    for (x, y) in [(0, 0), (width - 1, 0), (0, height - 1), (width - 1, height - 1)] {
        let seed = colour(x, y);
        if edge[at(x, y)] || contrast(luminance(seed), behind) < 1.1 {
            continue;
        }
        let near = |other: [u8; 3]| seed.iter().zip(other).all(|(one, other)| one.abs_diff(other) <= 16);
        let mut stack = vec![(x, y)];
        edge[at(x, y)] = true;
        while let Some((x, y)) = stack.pop() {
            let next = [
                (x.checked_sub(1), Some(y)),
                (Some(x + 1).filter(|x| *x < width), Some(y)),
                (Some(x), y.checked_sub(1)),
                (Some(x), Some(y + 1).filter(|y| *y < height)),
            ];
            for (x, y) in next.into_iter().filter_map(|(x, y)| x.zip(y)) {
                if !edge[at(x, y)] && near(colour(x, y)) {
                    edge[at(x, y)] = true;
                    stack.push((x, y));
                }
            }
        }
    }
    let mut grown = edge.clone();
    for y in 0..height {
        for x in 0..width {
            if edge[at(x, y)] {
                for gy in y.saturating_sub(blend)..(y + blend + 1).min(height) {
                    for gx in x.saturating_sub(blend)..(x + blend + 1).min(width) {
                        grown[at(gx, gy)] = true;
                    }
                }
            }
        }
    }
    grown
}

/// WCAG's relative luminance of an sRGB colour.
fn luminance(colour: [u8; 3]) -> f32 {
    let linear = |channel: u8| {
        let c = f32::from(channel) / 255.;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let [r, g, b] = colour.map(linear);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG's contrast ratio between two luminances, 1 to 21.
fn contrast(one: f32, other: f32) -> f32 {
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Reply, Request};
    use image::Rgba;
    use serde_json::Value;

    fn node(role: &str, id: Option<&str>, label: Option<&str>, frame: (f32, f32, f32, f32), actions: &[&str]) -> Node {
        Node {
            role: role.into(),
            id: id.map(str::to_owned),
            label: label.map(str::to_owned),
            frame: Frame { x: frame.0, y: frame.1, width: frame.2, height: frame.3 },
            enabled: true,
            actions: actions.iter().map(|action| (*action).to_owned()).collect(),
            ..Node::default()
        }
    }

    fn window(children: Vec<Node>) -> Tree {
        let mut window = node("Window", None, None, (0., 0., 400., 300.), &[]);
        window.children = children;
        Tree { nodes: vec![window] }
    }

    fn found(findings: &[Finding]) -> Vec<String> {
        findings.iter().map(Finding::line).collect()
    }

    #[test]
    fn a_control_with_no_label_or_text_in_it_is_found() {
        let mut row = node("ListItem", Some("row"), None, (0., 0., 200., 30.), &["press"]);
        row.children = vec![node("Label", None, Some("Lunch?"), (0., 0., 100., 20.), &[])];
        let tree = window(vec![
            node("Button", Some("close"), None, (0., 0., 30., 30.), &["press"]),
            node("Button", Some("send"), Some("Send"), (40., 0., 30., 30.), &["press"]),
            row,
        ]);
        let items = Items::new(&tree, &[]);
        assert_eq!(
            found(&labels(&items)),
            ["no label: Button #close, VoiceOver says only what it is, not what it does"]
        );
    }

    #[test]
    fn only_the_dialog_in_front_is_checked() {
        let mut first = node("Dialog", Some("first"), Some("First"), (0., 0., 300., 300.), &[]);
        first.children = vec![node("Button", Some("in-first"), None, (10., 10., 30., 30.), &["press"])];
        let mut front = node("Dialog", Some("front"), Some("Front"), (100., 100., 300., 300.), &[]);
        front.children = vec![node("Button", Some("in-front"), None, (110., 110., 30., 30.), &["press"])];
        let tree = window(vec![node("Button", Some("behind"), None, (0., 0., 30., 30.), &["press"]), first, front]);
        let items = Items::new(&tree, &[]);
        assert_eq!(
            found(&labels(&items)),
            ["no label: Button #in-front, VoiceOver says only what it is, not what it does"]
        );
    }

    #[test]
    fn a_small_target_is_found_only_when_another_is_too_close() {
        let tree = window(vec![
            node("Button", Some("a"), Some("A"), (0., 0., 16., 16.), &["press"]),
            node("Button", Some("b"), Some("B"), (18., 0., 16., 16.), &["press"]),
            node("Button", Some("alone"), Some("Alone"), (200., 200., 16., 16.), &["press"]),
            node("Button", Some("big"), Some("Big"), (100., 100., 40., 40.), &["press"]),
        ]);
        let items = Items::new(&tree, &[]);
        let sizes = sizes(&items);
        assert_eq!(
            sizes.iter().map(|finding| finding.node.as_str()).collect::<Vec<_>>(),
            ["Button \"A\" #a", "Button \"B\" #b"]
        );
        assert_eq!(sizes[0].size, Some([16., 16.]));
    }

    #[test]
    fn tab_reach_and_order_go_by_the_nodes_it_went_to() {
        let mut list = node("List", Some("inbox"), None, (0., 100., 200., 80.), &["focus"]);
        list.children = vec![
            node("ListItem", Some("one"), Some("One"), (0., 100., 200., 40.), &["press"]),
            node("ListItem", Some("two"), Some("Two"), (0., 140., 200., 40.), &["press"]),
        ];
        let tree = window(vec![
            node("TextInput", Some("name"), Some("Name"), (0., 0., 200., 30.), &["focus"]),
            node("Button", Some("save"), Some("Save"), (0., 40., 80., 30.), &["press"]),
            node("Button", Some("never"), Some("Never"), (100., 40., 80., 30.), &["press"]),
            list,
        ]);
        let items = Items::new(&tree, &[]);
        let visited: Vec<String> = ["#save", "#inbox", "#name"].map(str::to_owned).into();
        assert_eq!(found(&reach(&items, &visited)), ["tab can't reach: Button \"Never\" #never, Tab never focuses it"]);
        // From the name field, which reads first, Tab goes to save and the
        // list, in order.
        assert!(order(&items, &visited).is_empty());
        let visited: Vec<String> = ["#name", "#inbox", "#save"].map(str::to_owned).into();
        assert_eq!(
            found(&order(&items, &visited)),
            ["tab order: List #inbox → Button \"Save\" #save, the one Tab goes to next reads before it"]
        );
        assert_eq!(
            found(&reach(&items, &[])),
            ["tab can't reach: the window, Tab focuses nothing: none of its 5 controls reaches the keyboard"]
        );
    }

    #[test]
    fn a_skip_file_leaves_nodes_out_of_one_check_or_all() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a11y.skip");
        std::fs::write(&file, "// icons\nlabel: #close\nsize: #a\n#b\n").unwrap();
        let skips = skips(&file).unwrap();
        let tree = window(vec![
            node("Button", Some("close"), None, (300., 0., 30., 30.), &["press"]),
            node("Button", Some("a"), None, (0., 0., 16., 16.), &["press"]),
            node("Button", Some("b"), Some("B"), (18., 0., 16., 16.), &["press"]),
        ]);
        let items = Items::new(&tree, &skips);
        assert_eq!(found(&labels(&items)), ["no label: Button #a, VoiceOver says only what it is, not what it does"]);
        assert!(sizes(&items).is_empty());
        assert_eq!(items.skipped().len(), 3);

        std::fs::write(&file, "contrast: [\n").unwrap();
        let problem = super::skips(&file).unwrap_err().message;
        assert!(problem.contains("a11y.skip:1:"), "{problem}");
    }

    /// A picture at 2 pixels a point, all `paper`, with a block of `ink`
    /// `height` points tall where the text goes.
    fn page(paper: [u8; 3], ink: [u8; 3], height: u32) -> RgbaImage {
        let mut image = RgbaImage::from_pixel(800, 600, Rgba([paper[0], paper[1], paper[2], 255]));
        for y in 22..22 + height * 2 {
            for x in (22..200).step_by(4) {
                image.put_pixel(x, y, Rgba([ink[0], ink[1], ink[2], 255]));
                image.put_pixel(x + 1, y, Rgba([ink[0], ink[1], ink[2], 255]));
            }
        }
        image
    }

    #[test]
    fn contrast_is_the_ink_against_the_colour_behind_it() {
        assert!((contrast(luminance([0, 0, 0]), luminance([255, 255, 255])) - 21.).abs() < 0.01);
        let tree = window(vec![node("Label", None, Some("Hint"), (10., 10., 100., 30.), &[])]);
        let items = Items::new(&tree, &[]);

        let grey = contrasts(&items, &page([255, 255, 255], [0x99, 0x99, 0x99], 12), 2.);
        assert_eq!(found(&grey), ["low contrast: Label \"Hint\", 2.84:1, needs 4.5:1: text #999999 on #ffffff"]);
        assert_eq!(grey[0].needs, Some(4.5));

        assert!(contrasts(&items, &page([255, 255, 255], [0x59, 0x59, 0x59], 12), 2.).is_empty());
        // Tall enough to be large text, so 3:1 is enough.
        let tree = window(vec![node("Label", None, Some("Title"), (10., 10., 200., 40.), &[])]);
        let items = Items::new(&tree, &[]);
        assert!(contrasts(&items, &page([255, 255, 255], [0x88, 0x88, 0x88], 22), 2.).is_empty());
        // Nothing drawn: nothing to check.
        assert!(contrasts(&items, &page([255, 255, 255], [255, 255, 255], 22), 2.).is_empty());
    }

    #[test]
    fn what_shows_past_a_rounded_cards_corners_is_not_its_text() {
        // A blue card with faint blue text, its corners cut round to the
        // beige page behind it, which stands out from the blue far more than
        // the text does.
        let (blue, faint, page_colour) = ([0x15, 0x65, 0xc0], [0x5c, 0x8e, 0xe0], [0xf5, 0xf1, 0xe8]);
        let mut image = page(blue, faint, 12);
        for y in 20..140 {
            for x in 20..400 {
                let corner = |cx: i32, cy: i32| ((x as i32 - cx).pow(2) + (y as i32 - cy).pow(2)) > 24 * 24;
                let (dx, dy) = (x < 44 || x >= 376, y < 44 || y >= 116);
                let cx = if x < 44 { 44 } else { 375 };
                let cy = if y < 44 { 44 } else { 115 };
                if dx && dy && corner(cx, cy) {
                    image.put_pixel(x, y, Rgba([page_colour[0], page_colour[1], page_colour[2], 255]));
                }
            }
        }
        let tree = window(vec![node("Label", Some("blue"), Some("Blue"), (10., 10., 190., 60.), &[])]);
        let items = Items::new(&tree, &[]);
        let found = contrasts(&items, &image, 2.);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].detail.contains("text #5c8ee0 on #1565c0"), "{}", found[0].detail);
    }

    #[test]
    fn a_row_half_out_of_its_list_is_measured_where_it_shows() {
        // The list ends at y 40 with a light border under it; the row's
        // frame runs on to y 60, so the border is in its frame but not in
        // what it shows.
        let mut image = page([255, 255, 255], [0x20, 0x20, 0x20], 12);
        for x in 0..image.width() {
            for y in 80..84 {
                image.put_pixel(x, y, Rgba([0xbd, 0xb6, 0xa6, 255]));
            }
        }
        let row = node("ListItem", Some("row-2"), Some("Row 2"), (10., 30., 180., 30.), &["press"]);
        let mut list = node("List", Some("rows"), Some("Rows"), (0., 0., 200., 42.), &["focus"]);
        list.children = vec![row.clone()];
        let tree = window(vec![list]);
        let items = Items::new(&tree, &[]);
        assert_eq!(items.shown_part(2), Frame { x: 10., y: 30., width: 180., height: 12. });
        assert!(contrasts(&items, &image, 2.).is_empty(), "{:?}", contrasts(&items, &image, 2.));
        // Out of the list, all its frame shows, border and all.
        let tree = window(vec![row]);
        let items = Items::new(&tree, &[]);
        assert_eq!(found(&contrasts(&items, &image, 2.)).len(), 1);
    }

    #[test]
    fn a_field_tab_types_into_is_put_back_and_not_walked() {
        for actions in [json!(["focus", "set_text"]), json!(["focus"])] {
            field_tab_types_into(actions);
        }
    }

    fn field_tab_types_into(actions: Value) {
        let text = std::sync::Arc::new(Mutex::new(String::from("Hi")));
        let held = text.clone();
        let fake = Fake::start(move |request| {
            let mut held = held.lock().unwrap();
            if request.line() == "POST /act" {
                let body = request.json();
                if body["key"] == "tab" {
                    held.push('\t');
                } else if body["key"] == "backspace" {
                    held.pop();
                } else if let Some(put) = body["set_text"]["text"].as_str() {
                    *held = put.to_owned();
                }
                return Reply::json(200, json!({}));
            }
            Reply::json(
                200,
                json!({
                    "rev": 1, "window": {"width": 400.0, "height": 300.0, "scale": 2.0},
                    "nodes": [{"ref": 1, "role": "Window", "frame": {"x": 0.0, "y": 0.0, "width": 400.0, "height": 300.0},
                               "enabled": true, "focused": false, "children": [
                        {"ref": 2, "role": "TextInput", "id": "reply", "label": "Reply", "value": *held,
                         "frame": {"x": 0.0, "y": 0.0, "width": 200.0, "height": 40.0},
                         "enabled": true, "focused": true, "actions": actions}
                    ]}]
                }),
            )
        });
        let client = Client::new(fake.port, "t");
        let tree = client.tree().unwrap().tree();
        assert_eq!(
            tab_walk(&client, &tree),
            Err("Tab types into TextInput \"Reply\" #reply, which has the focus".into())
        );
        assert_eq!(*text.lock().unwrap(), "Hi");
    }

    #[test]
    fn it_walks_tab_through_an_app_and_puts_the_focus_back() {
        // Tab goes round nothing, a and b; c never gets the focus. b has it
        // to start with.
        let focus = std::sync::Arc::new(Mutex::new(2usize));
        let at = focus.clone();
        let fake = Fake::start(move |request| {
            let mut at = at.lock().unwrap();
            if request.line() == "POST /act" {
                let body = request.json();
                if body["key"] == "tab" {
                    *at = (*at + 1) % 3;
                } else if body["focus"]["ref"] == 3 {
                    *at = 2;
                }
                return Reply::json(200, json!({}));
            }
            let button = |reference: u64, id: &str, x: f32, focused: bool| {
                json!({"ref": reference, "role": "Button", "id": id, "label": id,
                       "frame": {"x": x, "y": 0.0, "width": 40.0, "height": 40.0},
                       "enabled": true, "focused": focused, "actions": ["press", "focus"]})
            };
            Reply::json(
                200,
                json!({
                    "rev": 1, "window": {"width": 400.0, "height": 300.0, "scale": 2.0},
                    "nodes": [{"ref": 1, "role": "Window", "frame": {"x": 0.0, "y": 0.0, "width": 400.0, "height": 300.0},
                               "enabled": true, "focused": false, "children": [
                        button(2, "a", 0., *at == 1), button(3, "b", 50., *at == 2), button(4, "c", 100., false)
                    ]}]
                }),
            )
        });
        let client = Client::new(fake.port, "t");
        let tree = client.tree().unwrap().tree();
        let visited = tab_walk(&client, &tree).unwrap();
        assert_eq!(visited, ["#a", "#b"]);
        let items = Items::new(&tree, &[]);
        assert_eq!(found(&reach(&items, &visited)), ["tab can't reach: Button \"c\" #c, Tab never focuses it"]);
        let acts: Vec<Value> =
            fake.requests().iter().filter(|request| request.line() == "POST /act").map(Request::json).collect();
        assert_eq!(acts.iter().filter(|act| act["key"] == "tab").count(), 5);
        assert_eq!(acts.last(), Some(&json!({"focus": {"ref": 3}})));
        assert_eq!(*focus.lock().unwrap(), 2);
    }

    #[test]
    fn an_app_that_takes_no_keys_is_noted_not_failed() {
        let fake = Fake::start(|request| match request.line().as_str() {
            "POST /act" => Reply::error(501, "unsupported", "no key presses here"),
            "GET /shot" => Reply::error(501, "unsupported", "no shots here"),
            _ => Reply::json(200, crate::fake::tree()),
        });
        let client = Client::new(fake.port, "t");
        let tree = client.tree().unwrap().tree();
        let screen = check(&client, &tree, &[], true);
        assert!(screen.findings.is_empty(), "{:?}", screen.findings);
        assert_eq!(screen.notes.len(), 2, "{:?}", screen.notes);
        assert!(screen.notes[1].starts_with("tab and order weren't checked: this app doesn't take key presses"));
    }
}
