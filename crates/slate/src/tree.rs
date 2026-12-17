//! The window's accessibility tree as a drive reads it, and how a step picks
//! one node out of it. No GPUI in here, so the `slate` command and tests can
//! use it.
//!
//! GPUI builds the tree with AccessKit from the elements that have both an
//! `.id(...)` and a `.role(...)`. Slate reads it the way VoiceOver does,
//! through macOS's accessibility API in the app's own process, which gives
//! each node's role, text and frame, then adds the GPUI view and source line
//! that made it, where it can tell which GPUI node is which.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::select::Selector;

/// A `tree` step's record, saved as `<name>.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tree {
    /// The window's top nodes (usually one, the window itself).
    pub nodes: Vec<Node>,
}

/// One element in the accessibility tree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// The in-app server's handle for the node, valid for the tree it came
    /// from (`docs/protocol.md`). None in a tree a drive reads itself.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub node_ref: Option<u64>,
    /// What the element is, as the app named it (`Role::Label` is `Label`),
    /// or as macOS does when Slate can't tell.
    pub role: String,
    /// What macOS calls it, without its `AX`: a `Label` is `StaticText`.
    /// Empty for a node from an app that isn't on a Mac (Flutter).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mac_role: String,
    /// The element's `.accessibility_id(...)`, which stays the same from run
    /// to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Its text: an `.aria_label(...)`, or what a `text!` reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Its value: what a text field holds, or a number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// What happens when it's used (Flutter's semantics hint).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Whether a checkbox, switch or radio button is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    /// Whether a row, tab or item is the chosen one of its set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<bool>,
    /// Whether a disclosure, menu, popup or tree row is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded: Option<bool>,
    /// Whether it's loading or working.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<bool>,
    /// Whether a field's value fails its validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid: Option<bool>,
    /// Whether it's the one you're on: the page, step or place in a set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<bool>,
    /// Where it is, in window points from the window's top left.
    pub frame: Frame,
    pub enabled: bool,
    pub focused: bool,
    /// In the tree but not drawn (offstage, or excluded from what a screen
    /// reader reads). Selectors skip it, and everything inside it, unless
    /// they ask for `[hidden]`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    /// Its middle is out of view: outside the window, or scrolled out of a
    /// scroll area or list it's in. See [`Tree::mark_clipped`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub clipped: bool,
    /// Something drawn after it, and so over it, takes its middle: a click
    /// there would land on that instead. See [`Tree::mark_covered`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub covered: bool,
    /// What a step can do to it: `press`, `focus`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// The GPUI view that rendered it, like `midna_app::Sidebar`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// Where the element was built, `file:line:column` (debug builds only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
    /// Which element this is among those read from the window, in the order
    /// read, so the app can act on it.
    #[serde(skip)]
    pub handle: usize,
}

/// A state the tree reports on each node (`docs/visible-state.md`). Every
/// node has `disabled` (the opposite of `enabled`) and `focused`; the others
/// only where the app gives the node that state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeState {
    Selected,
    Checked,
    Expanded,
    Disabled,
    Focused,
    Busy,
    Invalid,
    Current,
}

/// The states by name, in the order `docs/visible-state.md` lists them.
pub const NODE_STATES: &[(&str, NodeState)] = &[
    ("selected", NodeState::Selected),
    ("checked", NodeState::Checked),
    ("expanded", NodeState::Expanded),
    ("disabled", NodeState::Disabled),
    ("focused", NodeState::Focused),
    ("busy", NodeState::Busy),
    ("invalid", NodeState::Invalid),
    ("current", NodeState::Current),
];

impl NodeState {
    pub fn name(self) -> &'static str {
        NODE_STATES.iter().find(|(_, state)| *state == self).map_or("", |(name, _)| name)
    }

    /// How a node that never has the state is described: `not something
    /// that selects`.
    pub fn absent(self) -> &'static str {
        match self {
            NodeState::Selected => "not something that selects",
            NodeState::Checked => "not something that checks",
            NodeState::Expanded => "not something that expands",
            NodeState::Busy => "not something that reports busy",
            NodeState::Invalid => "not something that validates",
            NodeState::Current => "not something that can be current",
            NodeState::Disabled | NodeState::Focused => "",
        }
    }
}

/// The first ref [`Tree::add_read_refs`] gives. GPUI's AccessKit ids are
/// hashes, so one lands among these only by a one in 2^32 chance.
pub const READ_REF: u64 = 1 << 52;

/// Whether a ref is one [`Tree::add_read_refs`] gave.
pub fn is_read_ref(node_ref: u64) -> bool {
    (READ_REF..READ_REF + (1 << 20)).contains(&node_ref)
}

/// A rectangle in window points from the window's top left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Frame {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2., self.y + self.height / 2.)
    }

    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    fn is_empty(&self) -> bool {
        self.width <= 0. || self.height <= 0.
    }

    /// Where it overlaps `other`, empty where they don't.
    /// The part of the frame inside `other`.
    pub fn intersect(&self, other: &Frame) -> Frame {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        Frame { x, y, width: (right - x).max(0.), height: (bottom - y).max(0.) }
    }
}

/// The node a step acts on: its accessibility id (`"send"`), what it is and
/// says (`{"role": "button", "label": "Send"}`), a selector
/// (`{"select": "row in #inbox first"}`, see [`crate::select`]), or, on the
/// wire to an in-app server, the `ref` of a node in its tree (`{"ref": 41}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "TargetForm", into = "TargetForm")]
pub enum Target {
    Id(String),
    Match(Query),
    Select(Selector),
    Ref(u64),
}

/// How a target is written in a steps file. A selector is read and checked
/// as the file is, so one that doesn't read stops the run before the app
/// starts, with its column.
#[derive(Clone, Serialize)]
#[serde(untagged)]
enum TargetForm {
    Id(String),
    Select(SelectForm),
    Ref(RefForm),
    Match(Query),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectForm {
    select: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefForm {
    #[serde(rename = "ref")]
    node_ref: u64,
}

/// Read by its shape rather than untagged, so a form that doesn't read
/// says what's wrong with it instead of matching none.
impl<'de> Deserialize<'de> for TargetForm {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let value = serde_json::Value::deserialize(deserializer)?;
        match &value {
            serde_json::Value::String(id) => Ok(TargetForm::Id(id.clone())),
            serde_json::Value::Object(form) if form.contains_key("select") => {
                serde_json::from_value(value).map(TargetForm::Select).map_err(D::Error::custom)
            }
            serde_json::Value::Object(form) if form.contains_key("ref") => {
                serde_json::from_value(value).map(TargetForm::Ref).map_err(D::Error::custom)
            }
            serde_json::Value::Object(_) => {
                serde_json::from_value(value).map(TargetForm::Match).map_err(D::Error::custom)
            }
            _ => Err(D::Error::custom(
                "a node is an id (\"send\"), a role and label ({\"role\": \"button\", \"label\": \"Send\"}) or a selector ({\"select\": \"#send\"})",
            )),
        }
    }
}

impl TryFrom<TargetForm> for Target {
    type Error = String;

    fn try_from(form: TargetForm) -> Result<Self, String> {
        Ok(match form {
            TargetForm::Id(id) => Target::Id(id),
            TargetForm::Match(query) => Target::Match(query),
            TargetForm::Ref(RefForm { node_ref }) => Target::Ref(node_ref),
            TargetForm::Select(SelectForm { select }) => {
                Target::Select(Selector::parse(&select).map_err(|error| format!("selector {select:?}: {error}"))?)
            }
        })
    }
}

impl From<Target> for TargetForm {
    fn from(target: Target) -> Self {
        match target {
            Target::Id(id) => TargetForm::Id(id),
            Target::Match(query) => TargetForm::Match(query),
            Target::Select(selector) => TargetForm::Select(SelectForm { select: selector.to_string() }),
            Target::Ref(node_ref) => TargetForm::Ref(RefForm { node_ref }),
        }
    }
}

/// The fields a node must all have. A role matches the app's name for it or
/// macOS's, without case or spaces, so `text field` finds a `TextInput`
/// (macOS's `TextField`); ids and labels are matched exactly.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl Target {
    /// The step's target is something a node can match.
    pub fn check(&self) -> Result<(), String> {
        match self {
            Target::Id(id) if id.is_empty() => Err("the node's id is empty".into()),
            Target::Match(Query { id: None, role: None, label: None }) => {
                Err("say which node: an id, a role or a label".into())
            }
            _ => Ok(()),
        }
    }

    /// How the target reads in messages: `"send"`, `button "Send"`.
    pub fn describe(&self) -> String {
        match self {
            Target::Id(id) => format!("{id:?}"),
            Target::Select(selector) => selector.to_string(),
            Target::Ref(node_ref) => format!("ref {node_ref}"),
            Target::Match(query) => {
                let mut parts = Vec::new();
                if let Some(role) = &query.role {
                    parts.push(role.clone());
                }
                if let Some(label) = &query.label {
                    parts.push(format!("{label:?}"));
                }
                if let Some(id) = &query.id {
                    parts.push(format!("id {id:?}"));
                }
                parts.join(" ")
            }
        }
    }

    /// The target as a selector: an id is `#id`, a query its role with an
    /// exact label and id. None for a ref, which no selector says.
    pub fn selector(&self) -> Option<Selector> {
        match self {
            Target::Id(id) => Some(Selector::exact(self.describe(), None, None, Some(id))),
            Target::Match(query) => Some(Selector::exact(
                self.describe(),
                query.role.as_deref(),
                query.label.as_deref(),
                query.id.as_deref(),
            )),
            Target::Select(selector) => Some(selector.clone()),
            Target::Ref(_) => None,
        }
    }
}

/// Whether two roles are the same once `AX`, case, spaces and dashes are
/// set aside.
pub(crate) fn same_role(wanted: &str, role: &str) -> bool {
    let bare = |role: &str| {
        let role = role.strip_prefix("AX").unwrap_or(role);
        role.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_ascii_lowercase()
    };
    bare(wanted) == bare(role)
}

impl Tree {
    /// Every node, parents before their children.
    pub fn all(&self) -> Vec<&Node> {
        fn walk<'a>(nodes: &'a [Node], into: &mut Vec<&'a Node>) {
            for node in nodes {
                into.push(node);
                walk(&node.children, into);
            }
        }
        let mut all = Vec::new();
        walk(&self.nodes, &mut all);
        all
    }

    /// The one node `target` picks, which must show: a press or a click
    /// lands in the middle of it, so one out of the window's view or
    /// scrolled out of its scroll area would miss.
    pub fn find_shown(&self, target: &Target) -> Result<&Node, String> {
        let node = self.find(target)?;
        let outside = self.nodes.first().is_some_and(|window| !window.frame.contains(node.frame.center()));
        if node.clipped || outside {
            return Err(format!("{} is out of the window's view; scroll to it first", node.describe()));
        }
        Ok(node)
    }

    /// How many nodes `target` matches.
    pub fn count(&self, target: &Target) -> usize {
        self.matching(target).len()
    }

    /// The nodes `target` matches: those its selector picks, or the one
    /// with its ref, hidden or not.
    pub fn matching(&self, target: &Target) -> Vec<&Node> {
        match target.selector() {
            Some(selector) => self.select(&selector),
            None => {
                let Target::Ref(wanted) = target else { unreachable!("only a ref has no selector") };
                self.all().into_iter().filter(|node| node.node_ref == Some(*wanted)).collect()
            }
        }
    }

    /// The one node `target` picks. More than one is an error that lists
    /// them, so a step never acts on a node by chance.
    pub fn find(&self, target: &Target) -> Result<&Node, String> {
        let found = self.matching(target);
        match found.as_slice() {
            [node] => Ok(node),
            [] => Err(format!("no node is {}", target.describe())),
            many => Err(format!(
                "{} nodes are {}: {}; add a role, label or id, or pick one with first or nth 2",
                many.len(),
                target.describe(),
                many.iter().map(|node| node.describe()).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    /// Adds the GPUI view, source line and AccessKit id (its `ref`) of each
    /// node from GPUI's own record of the tree (`Window::debug_a11y_tree_json`). The two trees come from
    /// the same AccessKit update, so their nodes pair up in order; where a
    /// node's children don't number the same in both, that part stays
    /// without them rather than risk a wrong pairing.
    pub fn add_gpui_record(&mut self, record: &str) {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(record) else {
            return;
        };
        let nodes = &record["nodes"];
        let Some(root) = record["root"].as_str() else {
            return;
        };
        pair(&mut self.nodes, &[root], nodes);
    }

    /// Gives each node GPUI's record didn't give a ref one from the order it
    /// was read in, [`READ_REF`] and up. Such a ref is good only while the
    /// tree stays as it was read.
    pub fn add_read_refs(&mut self) {
        fn walk(nodes: &mut [Node]) {
            for node in nodes {
                if node.node_ref.is_none() {
                    node.node_ref = Some(READ_REF + node.handle as u64);
                }
                walk(&mut node.children);
            }
        }
        walk(&mut self.nodes);
    }

    /// Marks each node whose middle is out of view: outside the top nodes
    /// (the window), or outside a scroll area, web view or list of rows it's
    /// in, scrolled out of it. Other nodes don't clip what's in them, since
    /// a popover can draw outside the node that holds it.
    pub fn mark_clipped(&mut self) {
        fn walk(nodes: &mut [Node], view: Option<Frame>) {
            for node in nodes {
                node.clipped = view.is_some_and(|view| !view.contains(node.frame.center()));
                let inner = inner_view(node, view);
                walk(&mut node.children, inner);
            }
        }
        walk(&mut self.nodes, None);
    }

    /// Marks each node whose middle something drawn over it takes: a node
    /// later in the tree, and not inside it, whose frame holds that point
    /// and which isn't hidden or scrolled out of view there. The tree is in
    /// the order the app draws it, each child over the ones before it, so
    /// this is the hit test a screen reader does (AccessKit's): the top
    /// node at a point is the last one in the tree that holds it. Like
    /// that hit test, a plain container (a `GenericContainer` with no text
    /// or action) takes no point itself, only what's in it does: a layout
    /// layer that fills the window, such as one that holds toasts, covers
    /// only where it draws something.
    pub fn mark_covered(&mut self) {
        /// A node in drawing order: its frame, the area it shows in, whether
        /// it's drawn, and where in the list its own nodes end.
        struct Drawn {
            frame: Frame,
            view: Option<Frame>,
            drawn: bool,
            end: usize,
        }
        fn list(nodes: &[Node], view: Option<Frame>, hidden: bool, into: &mut Vec<Drawn>) {
            for node in nodes {
                let at = into.len();
                let hidden = hidden || node.hidden;
                into.push(Drawn { frame: node.frame, view, drawn: !hidden && takes_hits(node), end: 0 });
                list(&node.children, inner_view(node, view), hidden, into);
                into[at].end = into.len();
            }
        }
        fn mark(nodes: &mut [Node], drawn: &[Drawn], at: &mut usize) {
            for node in nodes {
                let this = &drawn[*at];
                let middle = this.frame.center();
                node.covered = drawn[this.end..].iter().any(|over| {
                    over.drawn && over.frame.contains(middle) && over.view.is_none_or(|view| view.contains(middle))
                });
                *at += 1;
                mark(&mut node.children, drawn, at);
            }
        }
        let mut drawn = Vec::new();
        list(&self.nodes, None, false, &mut drawn);
        mark(&mut self.nodes, &drawn, &mut 0);
    }

    /// The node a click at `at` would land on, by the hit test
    /// [`Tree::mark_covered`] does: the last node in the tree that holds the
    /// point, is drawn there, and takes hits. Never the top node (the
    /// window): None where nothing else is.
    pub fn hit(&self, at: (f32, f32)) -> Option<&Node> {
        fn walk<'a>(nodes: &'a [Node], view: Option<Frame>, top: bool, at: (f32, f32), hit: &mut Option<&'a Node>) {
            for node in nodes.iter().filter(|node| !node.hidden) {
                let shows = view.is_none_or(|view| view.contains(at));
                if !top && shows && takes_hits(node) && node.frame.contains(at) {
                    *hit = Some(node);
                }
                walk(&node.children, inner_view(node, view), false, at, hit);
            }
        }
        let mut hit = None;
        walk(&self.nodes, None, true, at, &mut hit);
        hit
    }

    /// The nodes `node` is in, the window first and its parent last.
    pub fn ancestors(&self, node: &Node) -> Vec<&Node> {
        fn walk<'a>(nodes: &'a [Node], handle: usize, path: &mut Vec<&'a Node>) -> bool {
            for node in nodes {
                if node.handle == handle {
                    return true;
                }
                path.push(node);
                if walk(&node.children, handle, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
        let mut path = Vec::new();
        walk(&self.nodes, node.handle, &mut path);
        path
    }

    /// What a scroll for `node` goes over: the scroll area it's in, else its
    /// parent, which is where a list that scrolls shows its rows.
    pub fn scroll_area_of(&self, node: &Node) -> Option<&Node> {
        let ancestors = self.ancestors(node);
        ancestors.iter().rev().find(|node| scrolls(node)).or(ancestors.last()).copied()
    }

    /// The scroll areas in the window.
    pub fn scroll_areas(&self) -> Vec<&Node> {
        self.all().into_iter().filter(|node| scrolls(node)).collect()
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, text + "\n")
    }
}

/// Whether a hit test can land on the node itself, not only on what's in
/// it: anything but a container with no text or action.
fn takes_hits(node: &Node) -> bool {
    !same_role("GenericContainer", &node.role) || node.label.is_some() || !node.actions.is_empty()
}

/// The area what's inside `node` shows in, given the area `node` shows in:
/// the top node (the window) starts it, and a scroll area, web view, or
/// list of rows ([`holds_rows`]) cuts it to its own frame.
fn inner_view(node: &Node, view: Option<Frame>) -> Option<Frame> {
    let clips = scrolls(node) || holds_rows(node) || same_role("WebArea", &node.role);
    match view {
        None if !node.frame.is_empty() => Some(node.frame),
        Some(view) if clips && !node.frame.is_empty() => Some(view.intersect(&node.frame)),
        view => view,
    }
}

/// Whether the node is a list, table, grid or tree, which shows its rows
/// only inside its own frame. A list that scrolls need not say so: a GPUI
/// `div` with `overflow_y_scroll` reaches the tree as a plain `List`, with
/// no scroll role or action, and the rows scrolled out of it keep frames
/// outside it, over whatever is drawn there.
fn holds_rows(node: &Node) -> bool {
    ["List", "ListBox", "Table", "Grid", "Tree", "TreeGrid", "Outline"]
        .iter()
        .any(|role| same_role(role, &node.role) || same_role(role, &node.mac_role))
}

/// Whether the node scrolls what's in it: a scroll area, or one that takes
/// a scroll action.
fn scrolls(node: &Node) -> bool {
    ["ScrollArea", "ScrollView"].iter().any(|role| same_role(role, &node.role) || same_role(role, &node.mac_role))
        || node.actions.iter().any(|action| action.starts_with("scroll"))
}

fn pair(nodes: &mut [Node], keys: &[&str], record: &serde_json::Value) {
    if nodes.len() != keys.len() {
        return;
    }
    for (node, key) in nodes.iter_mut().zip(keys) {
        let gpui = &record[*key];
        node.node_ref = gpui["accesskit_id"].as_str().and_then(|id| id.parse().ok()).or(node.node_ref);
        if let Some(role) = gpui["aria"]["role"].as_str() {
            node.role = role.to_owned();
        }
        if gpui.get("aria").is_some() {
            add_states(node, &gpui["aria"]);
        }
        node.view = gpui["view"].as_str().map(str::to_owned).or(node.view.take());
        node.source = gpui["source_location"].as_str().map(str::to_owned).or(node.source.take());
        let children: Vec<&str> = gpui["children"]
            .as_array()
            .map(|ids| ids.iter().filter_map(|id| id.as_str()).collect())
            .unwrap_or_default();
        pair(&mut node.children, &children, record);
    }
}

/// The states GPUI's record gives a node, which macOS reads only in part:
/// it says `selected` only for an item in a list that selects, never says
/// `expanded`, and gives a tab's `selected` as its value, which reads as
/// `checked`. The record is AccessKit's own node, so where it pairs it says
/// which states the app set. A `Mixed` toggle is neither on nor off, so it
/// leaves `checked` out, as a mixed checkbox in Flutter does.
fn add_states(node: &mut Node, aria: &serde_json::Value) {
    node.selected = aria["selected"].as_bool();
    node.expanded = aria["expanded"].as_bool();
    node.checked = match aria["toggled"].as_str() {
        Some("True") => Some(true),
        Some("False") => Some(false),
        _ => None,
    };
}

impl Node {
    /// How the node reads in messages: `Button "Send" at 24,245`.
    pub fn describe(&self) -> String {
        let mut text = self.role.clone();
        if let Some(label) = &self.label {
            text.push_str(&format!(" {label:?}"));
        }
        if let Some(id) = &self.id {
            text.push_str(&format!(" (id {id:?})"));
        }
        text + &format!(" at {},{}", self.frame.x, self.frame.y)
    }

    /// Whether it scrolls what's in it: a scroll area, or one that takes a
    /// scroll action.
    pub fn scrolls(&self) -> bool {
        scrolls(self)
    }

    /// Whether it's a list, table, grid or tree, which shows its rows only
    /// inside its own frame, and which a scroll over its rows moves.
    pub fn holds_rows(&self) -> bool {
        holds_rows(self)
    }

    /// The node's state: `None` where the app doesn't give the node it.
    /// `disabled` and `focused` are on every node.
    pub fn state(&self, state: NodeState) -> Option<bool> {
        match state {
            NodeState::Selected => self.selected,
            NodeState::Checked => self.checked,
            NodeState::Expanded => self.expanded,
            NodeState::Disabled => Some(!self.enabled),
            NodeState::Focused => Some(self.focused),
            NodeState::Busy => self.busy,
            NodeState::Invalid => self.invalid,
            NodeState::Current => self.current,
        }
    }

    /// Whether the node is in the state: `false` where the app doesn't give
    /// it the state.
    pub fn is(&self, state: NodeState) -> bool {
        self.state(state) == Some(true)
    }

    /// Whether a step can do `action` (`press`, `focus`, `set_value`) to it.
    pub fn can(&self, action: &str) -> bool {
        self.actions.iter().any(|can| can == action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(role: &str, id: Option<&str>, label: Option<&str>, children: Vec<Node>) -> Node {
        Node {
            role: role.into(),
            mac_role: role.into(),
            id: id.map(Into::into),
            label: label.map(Into::into),
            frame: Frame { x: 10., y: 20., width: 100., height: 40. },
            enabled: true,
            children,
            ..Node::default()
        }
    }

    fn window() -> Tree {
        Tree {
            nodes: vec![node(
                "Group",
                None,
                None,
                vec![
                    node("Button", Some("send"), Some("Send"), vec![]),
                    node("Button", Some("cancel"), Some("Cancel"), vec![]),
                    node("List", Some("inbox"), None, vec![node("Row", None, Some("Send"), vec![])]),
                ],
            )],
        }
    }

    fn target(json: &str) -> Target {
        let target: Target = serde_json::from_str(json).unwrap();
        target.check().unwrap();
        target
    }

    #[test]
    fn finds_a_node_by_id_or_by_role_and_label() {
        let tree = window();
        assert_eq!(tree.find(&target(r#""cancel""#)).unwrap().label.as_deref(), Some("Cancel"));
        assert_eq!(tree.find(&target(r#"{"role": "button", "label": "Send"}"#)).unwrap().id.as_deref(), Some("send"));
        assert_eq!(tree.find(&target(r#"{"role": "AXRow"}"#)).unwrap().label.as_deref(), Some("Send"));
        assert_eq!(tree.find(&target(r#"{"role": "r o-w"}"#)).unwrap().label.as_deref(), Some("Send"));
        assert_eq!(tree.find(&target(r#"{"id": "inbox", "role": "list"}"#)).unwrap().role, "List");
    }

    #[test]
    fn refuses_a_target_that_is_missing_or_ambiguous() {
        let tree = window();
        assert_eq!(tree.count(&target(r#"{"label": "Send"}"#)), 2);
        let missing = tree.find(&target(r#""archive""#)).unwrap_err();
        assert_eq!(missing, r#"no node is "archive""#);
        let ambiguous = tree.find(&target(r#"{"label": "Send"}"#)).unwrap_err();
        assert!(
            ambiguous.starts_with(r#"2 nodes are "Send": Button "Send" (id "send") at 10,20, Row "Send""#),
            "{ambiguous}"
        );
    }

    #[test]
    fn a_node_out_of_view_cannot_be_pressed_or_clicked() {
        let mut tree = window();
        tree.nodes[0].frame = Frame { x: 0., y: 0., width: 800., height: 500. };
        tree.nodes[0].children[0].frame.y = 900.;
        assert!(tree.find_shown(&target(r#""send""#)).unwrap_err().contains("out of the window's view"));
        assert!(tree.find_shown(&target(r#""cancel""#)).is_ok());
    }

    #[test]
    fn a_scroll_goes_over_the_area_a_node_is_in() {
        let mut tree = window();
        let mut handle = 0;
        fn number(nodes: &mut [Node], handle: &mut usize) {
            for node in nodes {
                node.handle = *handle;
                *handle += 1;
                number(&mut node.children, handle);
            }
        }
        number(&mut tree.nodes, &mut handle);
        let row = tree.find(&target(r#"{"role": "row"}"#)).unwrap();
        let ancestors: Vec<&str> = tree.ancestors(row).iter().map(|node| node.role.as_str()).collect();
        assert_eq!(ancestors, ["Group", "List"]);
        assert_eq!(tree.scroll_area_of(row).unwrap().id.as_deref(), Some("inbox"));
        assert!(tree.scroll_areas().is_empty());
        tree.nodes[0].role = "ScrollArea".into();
        let row = tree.find(&target(r#"{"role": "row"}"#)).unwrap();
        assert_eq!(tree.scroll_area_of(row).unwrap().role, "ScrollArea");
        assert_eq!(tree.scroll_areas().len(), 1);
    }

    #[test]
    fn a_node_drawn_later_over_a_middle_covers_it() {
        let at = |x: f32, y: f32, width: f32, height: f32| Frame { x, y, width, height };
        let mut list = node("List", Some("inbox"), None, vec![]);
        list.frame = at(0., 0., 400., 300.);
        list.actions = vec!["scroll_down".into()];
        let mut row = node("Row", Some("row-1"), Some("Row 1"), vec![]);
        row.frame = at(0., 0., 400., 40.);
        let mut far = node("Row", Some("row-9"), Some("Row 9"), vec![]);
        far.frame = at(0., 320., 400., 40.);
        list.children = vec![row, far];
        // A button inside a card: the card's own content doesn't cover it.
        let mut button = node("Button", Some("send"), Some("Send"), vec![]);
        button.frame = at(300., 400., 80., 30.);
        let mut card = node("Group", Some("card"), None, vec![button]);
        card.frame = at(250., 380., 200., 80.);
        // A sheet drawn after the list, over its first row.
        let mut sheet = node("Group", Some("sheet"), None, vec![]);
        sheet.frame = at(0., 0., 400., 30.);
        // A hidden popover over the card covers nothing.
        let mut popover = node("Group", Some("popover"), None, vec![]);
        popover.frame = at(250., 380., 200., 80.);
        popover.hidden = true;
        // A banner drawn first, under the list, where row-9 is scrolled to:
        // row-9 doesn't cover it, being scrolled out of view there.
        let mut banner = node("Group", Some("banner"), None, vec![]);
        banner.frame = at(0., 320., 400., 40.);
        // A layer that fills the window, drawn last, with a toast in its
        // corner: only the toast covers anything.
        let mut toast = node("Label", Some("toast"), Some("Saved"), vec![]);
        toast.frame = at(600., 500., 200., 100.);
        let mut layer = node("GenericContainer", None, None, vec![toast]);
        layer.frame = at(0., 0., 800., 600.);
        let mut under = node("Button", Some("under"), Some("Under"), vec![]);
        under.frame = at(650., 520., 100., 40.);
        let mut window = node("Window", None, None, vec![list, card, sheet, popover, under, layer]);
        window.frame = at(0., 0., 800., 600.);
        let mut tree = Tree { nodes: vec![window] };
        tree.nodes[0].children.insert(0, banner);
        tree.mark_clipped();
        tree.mark_covered();
        let covered = |id: &str| tree.find(&Target::Id(id.into())).unwrap().covered;
        assert!(covered("row-1"));
        assert!(!covered("sheet"));
        assert!(!covered("send") && !covered("card"));
        assert!(!covered("inbox"), "the list's middle is past the sheet");
        assert!(!covered("banner"), "row-9 is scrolled out of view where it would cover the banner");
        assert!(covered("under"), "the toast is over it");
        assert!(!covered("sheet") && !covered("row-9"), "the layer itself covers nothing");
        let json = serde_json::to_value(tree.find(&Target::Id("row-1".into())).unwrap()).unwrap();
        assert_eq!(json["covered"], true);
    }

    #[test]
    fn a_list_clips_rows_scrolled_out_of_it_with_no_scroll_role() {
        // GPUI's overflow_y_scroll list: a plain List, no scroll action,
        // scrolled down so row-1 sits above it, over a card drawn earlier.
        let at = |x: f32, y: f32, width: f32, height: f32| Frame { x, y, width, height };
        let mut card = node("Label", Some("lazy"), Some("Built in render"), vec![]);
        card.frame = at(400., 0., 200., 56.);
        let mut above = node("ListItem", Some("row-1"), Some("Row 1"), vec![]);
        above.frame = at(400., 10., 300., 34.);
        let mut shown = node("ListItem", Some("row-5"), Some("Row 5"), vec![]);
        shown.frame = at(400., 100., 300., 34.);
        let mut list = node("List", Some("rows"), Some("Rows"), vec![above, shown]);
        list.frame = at(400., 80., 300., 200.);
        let mut window = node("Window", None, None, vec![card, list]);
        window.frame = at(0., 0., 800., 500.);
        let mut tree = Tree { nodes: vec![window] };
        tree.mark_clipped();
        tree.mark_covered();
        let get = |id: &str| tree.find(&Target::Id(id.into())).unwrap();
        assert!(get("row-1").clipped, "scrolled out of the list");
        assert!(!get("row-5").clipped);
        assert!(!get("lazy").covered, "row-1 isn't drawn where it would cover the card");
    }

    #[test]
    fn a_target_must_say_which_node() {
        assert!(serde_json::from_str::<Target>(r#"{}"#).unwrap().check().is_err());
        assert!(serde_json::from_str::<Target>(r#""""#).unwrap().check().is_err());
        assert!(serde_json::from_str::<Target>(r#"{"name": "Send"}"#).is_err());
    }

    #[test]
    fn pairs_gpui_views_and_source_lines_with_nodes() {
        let mut tree = window();
        tree.add_gpui_record(
            r#"{
                "root": "r",
                "nodes": {
                    "r": {"children": ["a", "b", "c"], "aria": {"role": "Window"}},
                    "a": {"view": "app::Composer", "source_location": "src/composer.rs:12:9", "aria": {"role": "Label"}, "accesskit_id": "18446744073709551557"},
                    "b": {"view": "app::Composer", "source_location": "src/composer.rs:20:9"},
                    "c": {"view": "app::Inbox", "children": ["d", "e"]},
                    "d": {"view": "app::Inbox"},
                    "e": {"view": "app::Inbox"}
                }
            }"#,
        );
        let all = tree.all();
        assert_eq!(all[1].source.as_deref(), Some("src/composer.rs:12:9"));
        assert_eq!((all[1].role.as_str(), all[1].mac_role.as_str()), ("Label", "Button"));
        assert_eq!(tree.find(&target(r#"{"role": "label"}"#)).unwrap().id.as_deref(), Some("send"));
        assert_eq!(tree.find(&target(r#"{"role": "button", "id": "send"}"#)).unwrap().role, "Label");
        assert_eq!(all[2].view.as_deref(), Some("app::Composer"));
        assert_eq!(all[3].view.as_deref(), Some("app::Inbox"));
        // The list has one row here and two in GPUI's record: left unpaired.
        assert_eq!(all[4].view, None);
        // GPUI's AccessKit id is the node's ref.
        assert_eq!(all[1].node_ref, Some(18_446_744_073_709_551_557));
        assert_eq!(all[2].node_ref, None);
    }

    #[test]
    fn takes_the_states_from_gpuis_record() {
        let mut tree = window();
        let list = &mut tree.nodes[0].children[2];
        // macOS gives a tab's selected state as its value, read as checked.
        list.children[0].checked = Some(true);
        list.children[0].selected = Some(false);
        tree.add_gpui_record(
            r#"{
                "root": "r",
                "nodes": {
                    "r": {"children": ["a", "b", "c"], "aria": {"role": "Window"}},
                    "a": {"aria": {"role": "Button"}},
                    "b": {"aria": {"role": "Switch", "toggled": "Mixed"}},
                    "c": {"children": ["d"], "aria": {"role": "List", "expanded": false}},
                    "d": {"aria": {"role": "Tab", "selected": true}}
                }
            }"#,
        );
        let all = tree.all();
        assert_eq!((all[1].selected, all[1].checked, all[1].expanded), (None, None, None));
        assert_eq!(all[2].checked, None, "a mixed toggle is neither on nor off");
        assert_eq!(all[3].expanded, Some(false));
        assert_eq!((all[4].selected, all[4].checked), (Some(true), None));
        assert!(all[4].is(NodeState::Selected) && !all[3].is(NodeState::Expanded));

        let mut switch = Tree { nodes: vec![node("CheckBox", Some("dark"), None, vec![])] };
        switch.add_gpui_record(r#"{"root": "r", "nodes": {"r": {"aria": {"role": "Switch", "toggled": "True"}}}}"#);
        assert_eq!(switch.nodes[0].checked, Some(true));
    }

    #[test]
    fn every_node_is_disabled_or_not_and_focused_or_not() {
        let mut send = node("Button", Some("send"), Some("Send"), vec![]);
        assert_eq!(send.state(NodeState::Disabled), Some(false));
        assert_eq!(send.state(NodeState::Focused), Some(false));
        assert_eq!(send.state(NodeState::Busy), None);
        send.enabled = false;
        send.busy = Some(true);
        send.invalid = Some(false);
        send.current = Some(true);
        assert!(send.is(NodeState::Disabled) && send.is(NodeState::Busy) && send.is(NodeState::Current));
        assert!(!send.is(NodeState::Invalid) && !send.is(NodeState::Expanded));
        let json = serde_json::to_value(&send).unwrap();
        assert_eq!((&json["busy"], &json["invalid"], &json["current"]), (&true.into(), &false.into(), &true.into()));
        assert!(json.get("expanded").is_none());
        let names: Vec<&str> = NODE_STATES.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["selected", "checked", "expanded", "disabled", "focused", "busy", "invalid", "current"]);
    }

    #[test]
    fn finds_a_node_by_its_ref() {
        let mut tree = window();
        let mut handle = 0;
        fn number(nodes: &mut [Node], handle: &mut usize) {
            for node in nodes {
                node.handle = *handle;
                *handle += 1;
                number(&mut node.children, handle);
            }
        }
        number(&mut tree.nodes, &mut handle);
        tree.nodes[0].children[1].node_ref = Some(41);
        tree.add_read_refs();
        let cancel = target(r#"{"ref": 41}"#);
        assert_eq!(cancel, Target::Ref(41));
        assert_eq!(cancel.describe(), "ref 41");
        assert_eq!(tree.find(&cancel).unwrap().id.as_deref(), Some("cancel"));
        assert_eq!(tree.find(&Target::Ref(7)).unwrap_err(), "no node is ref 7");
        // A node GPUI's record gave no ref gets one from the order it was read in.
        let send = tree.find(&target(r#""send""#)).unwrap().node_ref.unwrap();
        assert!(is_read_ref(send) && send == READ_REF + 1, "{send}");
        assert!(!is_read_ref(41));
        assert_eq!(serde_json::to_value(&cancel).unwrap(), serde_json::json!({"ref": 41}));
        assert!(serde_json::from_str::<Target>(r#"{"ref": 41, "id": "send"}"#).is_err());
    }

    #[test]
    fn writes_only_what_a_node_has() {
        let mut send = node("Button", Some("send"), Some("Send"), vec![]);
        send.actions = vec!["press".into()];
        let json = serde_json::to_value(&send).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "role": "Button", "mac_role": "Button", "id": "send", "label": "Send",
                "frame": {"x": 10.0, "y": 20.0, "width": 100.0, "height": 40.0},
                "enabled": true, "focused": false, "actions": ["press"]
            })
        );
        assert_eq!(send.frame.center(), (60., 40.));
    }
}
