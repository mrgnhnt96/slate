//! How Slate names a node: the selector a test would use for it, and how a
//! node reads in a report (`Button "Send"`). `slate pick` shows the one for
//! the node under the pointer, and `slate doctor ids` names the nodes it
//! finds with no id the same way. No GPUI in here.
//!
//! The selector is the node's `#id` when that picks only it, since ids stay
//! the same from run to run and language to language. Otherwise it's the
//! shortest of `role "Label"` and `role "Label" in #id`, for each id around
//! the node, that picks only it: the label says which node a reader means,
//! so it's kept when there's one. A node with no label, or whose label
//! doesn't tell it apart, tries `role` and `role in #id` the same way. When
//! none does, it's the nearest of those with `nth` added, and isn't unique:
//! another node like it coming or going changes which one it picks.

use crate::select::Selector;
use crate::tree::{Node, Tree};

/// The selector for a node, and whether it picks the node by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub selector: String,
    /// It picks only this node without a count (`nth`).
    pub unique: bool,
    /// How many nodes the selector without its count picks: 1 when unique.
    pub matches: usize,
}

/// The selector a test would use for `node`, a node of `tree`.
pub fn name(tree: &Tree, node: &Node) -> Name {
    let picks = |text: &str| match Selector::parse(text) {
        Ok(selector) => selector.select(tree),
        Err(_) => Vec::new(),
    };
    let only = |text: &str| matches!(picks(text).as_slice(), [one] if std::ptr::eq(*one, node));
    let unique = |selector: String| Name { selector, unique: true, matches: 1 };

    if let Some(id) = id_of(node) {
        let selector = id_selector(id);
        if only(&selector) {
            return unique(selector);
        }
    }
    let role = role_word(&node.role);
    let mut bases = Vec::new();
    if let Some(label) = node.label.as_deref().filter(|label| !label.is_empty()) {
        bases.push(format!("{role} {}", quote(label)));
    }
    bases.push(role);
    let around: Vec<String> = ids_around(tree, node).into_iter().map(id_selector).collect();
    for base in &bases {
        let scoped = around.iter().map(|within| format!("{base} in {within}"));
        let candidates = std::iter::once(base.clone()).chain(scoped);
        if let Some(best) = candidates.filter(|text| only(text)).min_by_key(|text| text.chars().count()) {
            return unique(best);
        }
    }
    let base = match around.first() {
        Some(within) => format!("{} in {within}", bases[0]),
        None => bases[0].clone(),
    };
    let found = picks(&base);
    let selector = match found.iter().position(|one| std::ptr::eq(*one, node)) {
        Some(at) => format!("{base} nth {}", at + 1),
        None => base,
    };
    Name { selector, unique: false, matches: found.len() }
}

/// The node's id, when it has one that isn't empty.
pub fn id_of(node: &Node) -> Option<&str> {
    node.id.as_deref().filter(|id| !id.is_empty())
}

/// The ids of the nodes `node` is in, its parent's first.
fn ids_around<'a>(tree: &'a Tree, node: &Node) -> Vec<&'a str> {
    fn walk<'a>(nodes: &'a [Node], node: &Node, path: &mut Vec<&'a Node>) -> bool {
        for one in nodes {
            if std::ptr::eq(one, node) {
                return true;
            }
            path.push(one);
            if walk(&one.children, node, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    let mut path = Vec::new();
    walk(&tree.nodes, node, &mut path);
    path.into_iter().rev().filter_map(id_of).collect()
}

/// A role as a selector writes it: `ListItem` is `listitem`. A role a
/// selector can't say as a word is `*`.
pub fn role_word(role: &str) -> String {
    let role = role.strip_prefix("AX").filter(|rest| !rest.is_empty()).unwrap_or(role);
    let word: String = role.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    if word.starts_with(|c: char| c.is_ascii_alphabetic()) { word } else { "*".to_owned() }
}

/// Text in quotes, as a selector reads it.
pub fn quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// An id as a selector: `#send`, or `#"row 3"` for one with other
/// characters than letters, digits, `-`, `_` and `.`.
pub fn id_selector(id: &str) -> String {
    let bare = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
    if !id.is_empty() && id.chars().all(bare) { format!("#{id}") } else { format!("#{}", quote(id)) }
}

/// How a node reads in a report: `Button "Send"`, or its role alone.
pub fn what(role: &str, label: Option<&str>) -> String {
    match label {
        Some(label) => format!("{role} {label:?}"),
        None => role.to_owned(),
    }
}

/// What `slate pick` says about a node: its role and label, and whether its
/// selector picks it by itself.
pub fn about(node: &Node, name: &Name) -> String {
    let what = what(&node.role, node.label.as_deref().filter(|label| !label.is_empty()));
    if name.unique {
        format!("{what} \u{b7} unique")
    } else {
        format!("{what} \u{b7} not unique: {} nodes match, so it counts", name.matches)
    }
}

/// A node's states as `slate pick` lists them: enabled or disabled, focused
/// when it is, then each state the node has, as `checked` or `not checked`,
/// and its value when it has one.
pub fn states(node: &Node) -> String {
    use crate::tree::{NODE_STATES, NodeState};
    let mut states = vec![if node.enabled { "enabled".to_owned() } else { "disabled".to_owned() }];
    if node.focused {
        states.push("focused".into());
    }
    for (word, state) in NODE_STATES {
        if matches!(state, NodeState::Disabled | NodeState::Focused) {
            continue;
        }
        match node.state(*state) {
            Some(true) => states.push((*word).into()),
            Some(false) => states.push(format!("not {word}")),
            None => {}
        }
    }
    if let Some(value) = node.value.as_deref().filter(|value| !value.is_empty()) {
        states.push(format!("value {}", quote(value)));
    }
    states.join(", ")
}

/// The nodes a selector would see, hidden ones left out, each with the id
/// of the nearest node it's in.
pub fn shown<'a>(nodes: &'a [Node], within: Option<&'a str>, into: &mut Vec<(&'a Node, Option<&'a str>)>) {
    for node in nodes.iter().filter(|node| !node.hidden) {
        into.push((node, within));
        shown(&node.children, id_of(node).or(within), into);
    }
}

/// Whether a test would want to act on it: a control's role, or an action
/// that presses, types or sets a value.
pub fn is_control(node: &Node) -> bool {
    const ACTIONS: [&str; 8] =
        ["press", "long_press", "set_text", "set_value", "increase", "decrease", "increment", "decrement"];
    const ROLES: [&str; 17] = [
        "button",
        "checkbox",
        "combobox",
        "link",
        "menuitem",
        "menuitemcheckbox",
        "menuitemradio",
        "multilinetextinput",
        "popupbutton",
        "radiobutton",
        "searchinput",
        "slider",
        "switch",
        "tab",
        "textfield",
        "textinput",
        "passwordinput",
    ];
    let role: String = node.role.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    let role = role.strip_prefix("ax").unwrap_or(&role);
    role != "window" && (ROLES.contains(&role) || node.actions.iter().any(|action| ACTIONS.contains(&action.as_str())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Target;

    fn mail() -> Tree {
        let mut tree: Tree = serde_json::from_str(include_str!("select/mail.json")).unwrap();
        tree.mark_clipped();
        tree
    }

    fn named(tree: &Tree, at: (f32, f32)) -> Name {
        name(tree, tree.hit(at).expect("a node there"))
    }

    #[test]
    fn an_id_that_picks_only_the_node_is_its_name() {
        let tree = mail();
        let send = tree.find(&Target::Id("send".into())).unwrap();
        assert_eq!(name(&tree, send), Name { selector: "#send".into(), unique: true, matches: 1 });
    }

    #[test]
    fn a_node_with_no_id_takes_the_shortest_selector_that_picks_only_it() {
        let tree = mail();
        assert_eq!(named(&tree, (100., 75.)).selector, r#"row "Archive""#);
        assert_eq!(named(&tree, (250., 320.)).selector, r#"label "Message""#);
    }

    #[test]
    fn rows_alike_are_told_apart_with_nth_and_say_so() {
        let mut tree = mail();
        for row in &mut tree.nodes[0].children[0].children {
            row.label = Some("Folder".into());
        }
        let name = named(&tree, (100., 75.));
        assert_eq!(name, Name { selector: r#"row "Folder" in #sidebar nth 2"#.into(), unique: false, matches: 3 });
        let picked = Selector::parse(&name.selector).unwrap();
        assert_eq!(picked.select(&tree)[0].frame.y, 70.);
    }

    #[test]
    fn a_shared_id_falls_back_to_role_and_label() {
        let mut tree = mail();
        tree.nodes[0].children[2].children[3].id = Some("action".into());
        tree.nodes[0].children[2].children[4].id = Some("action".into());
        assert_eq!(named(&tree, (650., 350.)).selector, r#"button "Send""#);
    }

    #[test]
    fn a_role_alone_is_scoped_by_the_ids_around_it() {
        let mut tree = mail();
        tree.nodes[0].children[1].children[0].children[0].id = None;
        tree.nodes[0].children[1].children[2].children[0].id = None;
        assert_eq!(named(&tree, (207., 42.)).selector, "image in #row-0");
    }

    #[test]
    fn the_hit_is_the_last_node_drawn_at_the_point() {
        let tree = mail();
        assert_eq!(tree.hit((207., 42.)).and_then(id_of), Some("unread-dot"));
        assert_eq!(tree.hit((500., 50.)).and_then(id_of), Some("row-0"));
        // Row 3 is scrolled out of the inbox, under the composer.
        assert_eq!(tree.hit((500., 310.)).and_then(id_of), Some("composer"));
        // The hidden Drafts row, and the window itself, take no hits.
        assert_eq!(tree.hit((100., 140.)).and_then(id_of), Some("sidebar"));
        assert_eq!(tree.hit((900., 10.)), None);
    }

    #[test]
    fn ids_and_labels_are_quoted_when_a_selector_needs_it() {
        assert_eq!(id_selector("row-3"), "#row-3");
        assert_eq!(id_selector("row 3"), "#\"row 3\"");
        assert_eq!(quote("say \"hi\"\n"), r#""say \"hi\"\n""#);
        assert_eq!(role_word("ListItem"), "listitem");
        assert_eq!(role_word("AXStaticText"), "statictext");
        assert_eq!(role_word("3d"), "*");
    }

    #[test]
    fn pick_says_what_the_node_is_and_what_states_it_has() {
        let tree = mail();
        let send = tree.find(&Target::Id("send".into())).unwrap();
        assert_eq!(about(send, &name(&tree, send)), "Button \"Send\" \u{b7} unique");
        let mut node = send.clone();
        node.enabled = true;
        assert_eq!(states(&node), "enabled");
        node.enabled = false;
        node.focused = true;
        node.checked = Some(false);
        node.expanded = Some(true);
        node.value = Some("50".into());
        assert_eq!(states(&node), r#"disabled, focused, not checked, expanded, value "50""#);
        let alike = Name { selector: "row nth 2".into(), unique: false, matches: 3 };
        node.label = None;
        assert_eq!(about(&node, &alike), "Button \u{b7} not unique: 3 nodes match, so it counts");
    }
}
