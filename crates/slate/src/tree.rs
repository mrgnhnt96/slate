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

/// A `tree` step's record, saved as `<name>.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tree {
    /// The window's top nodes (usually one, the window itself).
    pub nodes: Vec<Node>,
}

/// One element in the accessibility tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// What the element is, as the app named it (`Role::Label` is `Label`),
    /// or as macOS does when Slate can't tell.
    pub role: String,
    /// What macOS calls it, without its `AX`: a `Label` is `StaticText`.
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
    /// Whether a checkbox, switch or tab is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    /// Where it is, in window points from the window's top left.
    pub frame: Frame,
    pub enabled: bool,
    pub focused: bool,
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

/// A rectangle in window points from the window's top left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Frame {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2., self.y + self.height / 2.)
    }

    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

/// The node a step acts on: its accessibility id (`"send"`), or what it is
/// and says (`{"role": "button", "label": "Send"}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Target {
    Id(String),
    Match(Query),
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

    fn matches(&self, node: &Node) -> bool {
        match self {
            Target::Id(id) => node.id.as_deref() == Some(id),
            Target::Match(query) => {
                query.id.as_ref().is_none_or(|id| node.id.as_ref() == Some(id))
                    && query
                        .role
                        .as_deref()
                        .is_none_or(|role| same_role(role, &node.role) || same_role(role, &node.mac_role))
                    && query.label.as_ref().is_none_or(|label| node.label.as_ref() == Some(label))
            }
        }
    }
}

fn same_role(wanted: &str, role: &str) -> bool {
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

    /// The one node `target` picks, which must show in the window: a press
    /// or a click lands in the middle of it, so one scrolled out of view
    /// would miss.
    pub fn find_shown(&self, target: &Target) -> Result<&Node, String> {
        let node = self.find(target)?;
        match self.nodes.first() {
            Some(window) if !window.frame.contains(node.frame.center()) => {
                Err(format!("{} is out of the window's view; scroll to it first", node.describe()))
            }
            _ => Ok(node),
        }
    }

    /// How many nodes `target` matches.
    pub fn count(&self, target: &Target) -> usize {
        self.all().into_iter().filter(|node| target.matches(node)).count()
    }

    /// The one node `target` picks. More than one is an error that lists
    /// them, so a step never acts on a node by chance.
    pub fn find(&self, target: &Target) -> Result<&Node, String> {
        let found: Vec<&Node> = self.all().into_iter().filter(|node| target.matches(node)).collect();
        match found.as_slice() {
            [node] => Ok(node),
            [] => Err(format!("no node is {}", target.describe())),
            many => Err(format!(
                "{} nodes are {}: {}; add a role, label or id to pick one",
                many.len(),
                target.describe(),
                many.iter().map(|node| node.describe()).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    /// Adds the GPUI view and source line of each node from GPUI's own record
    /// of the tree (`Window::debug_a11y_tree_json`). The two trees come from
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

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, text + "\n")
    }
}

fn pair(nodes: &mut [Node], keys: &[&str], record: &serde_json::Value) {
    if nodes.len() != keys.len() {
        return;
    }
    for (node, key) in nodes.iter_mut().zip(keys) {
        let gpui = &record[*key];
        if let Some(role) = gpui["aria"]["role"].as_str() {
            node.role = role.to_owned();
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

    /// Whether a step can do `action` (`press`, `focus`) to it.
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
            value: None,
            checked: None,
            frame: Frame { x: 10., y: 20., width: 100., height: 40. },
            enabled: true,
            focused: false,
            actions: vec![],
            view: None,
            source: None,
            children,
            handle: 0,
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
                    "a": {"view": "app::Composer", "source_location": "src/composer.rs:12:9", "aria": {"role": "Label"}},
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
