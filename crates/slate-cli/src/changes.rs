//! The states each acting step changed, for the run report
//! (`docs/visible-state.md#the-run-report`): the trees from before and after
//! the step are compared node by node.

use std::collections::{HashMap, HashSet};

use slate::tree::{NODE_STATES, Node, NodeState, Tree, is_read_ref};

/// What tells a node apart from one tree to the next.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// The server's handle and the role: good for as long as the node lives.
    Ref(u64, String),
    /// An id one node in the tree has.
    Id(String),
    /// Roles, labels and places among like siblings, from the top.
    Path(String),
}

/// A node that changed state, came into the tree or left it.
pub enum Difference<'t> {
    /// Each state with what it was and is, and the node in both trees.
    States {
        key: Key,
        before: &'t Node,
        after: &'t Node,
        states: Vec<(NodeState, bool, bool)>,
    },
    Added(&'t Node),
    Removed(&'t Node),
}

/// Every node in the tree with its key and where its parent is in the list,
/// parents first. Hidden nodes and what's in them are left out, as selectors
/// leave them.
fn keyed(tree: &Tree) -> Vec<(Key, Option<usize>, &Node)> {
    fn walk<'t>(
        nodes: &'t [Node],
        parent: Option<usize>,
        path: &str,
        ids: &HashMap<&str, usize>,
        into: &mut Vec<(Key, Option<usize>, &'t Node)>,
    ) {
        let mut like: HashMap<(&str, Option<&str>), usize> = HashMap::new();
        for node in nodes.iter().filter(|node| !node.hidden) {
            let nth = like.entry((&node.role, node.label.as_deref())).or_default();
            let path = format!("{path}/{}:{:?}:{nth}", node.role, node.label);
            *nth += 1;
            let key = match (node.node_ref, node.id.as_deref()) {
                (Some(node_ref), _) if !is_read_ref(node_ref) => Key::Ref(node_ref, node.role.clone()),
                (_, Some(id)) if ids.get(id) == Some(&1) => Key::Id(id.to_owned()),
                _ => Key::Path(path.clone()),
            };
            let at = into.len();
            into.push((key, parent, node));
            walk(&node.children, Some(at), &path, ids, into);
        }
    }
    let mut ids: HashMap<&str, usize> = HashMap::new();
    for id in tree.all().into_iter().filter_map(|node| node.id.as_deref()) {
        *ids.entry(id).or_default() += 1;
    }
    let mut all = Vec::new();
    walk(&tree.nodes, None, "", &ids, &mut all);
    all
}

/// The key `node`, one of `tree`'s, has.
pub fn key_of(tree: &Tree, node: &Node) -> Option<Key> {
    keyed(tree).into_iter().find(|(_, _, found)| std::ptr::eq(*found, node)).map(|(key, ..)| key)
}

/// What differs from `before` to `after`: nodes whose states changed and
/// nodes added, in `after`'s order, then the ones removed. Of a subtree
/// added or removed, only its top node is told. A state the app doesn't give
/// a node counts as `false`.
pub fn between<'t>(before: &'t Tree, after: &'t Tree) -> Vec<Difference<'t>> {
    let (before, after) = (keyed(before), keyed(after));
    let was: HashMap<&Key, &Node> = before.iter().map(|(key, _, node)| (key, *node)).collect();
    let is: HashSet<&Key> = after.iter().map(|(key, ..)| key).collect();
    let mut differences = Vec::new();
    for (key, parent, node) in &after {
        match was.get(key) {
            Some(old) => {
                let states: Vec<_> = NODE_STATES
                    .iter()
                    .map(|(_, state)| (*state, old.is(*state), node.is(*state)))
                    .filter(|(_, from, to)| from != to)
                    .collect();
                if !states.is_empty() {
                    differences.push(Difference::States { key: key.clone(), before: old, after: node, states });
                }
            }
            None if parent.is_none_or(|at| was.contains_key(&after[at].0)) => differences.push(Difference::Added(node)),
            None => {}
        }
    }
    for (key, parent, node) in &before {
        if !is.contains(key) && parent.is_none_or(|at| is.contains(&before[at].0)) {
            differences.push(Difference::Removed(node));
        }
    }
    differences
}

/// A node as the report names it: `#row-3`, or `Button "Send"` without an id.
pub fn name(node: &Node) -> String {
    match (&node.id, &node.label) {
        (Some(id), _) => format!("#{id}"),
        (None, Some(label)) => format!("{} {label:?}", node.role),
        (None, None) => node.role.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn node(id: &str, more: Value, children: Vec<Value>) -> Value {
        let mut node = json!({
            "role": "ListItem", "id": id, "enabled": true, "focused": false, "children": children,
            "frame": {"x": 0.0, "y": 0.0, "width": 2.0, "height": 2.0}
        });
        node.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        node
    }

    fn tree(nodes: Vec<Value>) -> Tree {
        Tree { nodes: serde_json::from_value(Value::Array(nodes)).unwrap() }
    }

    fn told(before: &Tree, after: &Tree) -> Vec<String> {
        between(before, after)
            .iter()
            .map(|difference| match difference {
                Difference::States { after, states, .. } => {
                    let states: Vec<String> =
                        states.iter().map(|(state, from, to)| format!("{} {from} {to}", state.name())).collect();
                    format!("{}: {}", name(after), states.join(", "))
                }
                Difference::Added(node) => format!("added {}", name(node)),
                Difference::Removed(node) => format!("removed {}", name(node)),
            })
            .collect()
    }

    #[test]
    fn states_that_differ_and_the_tops_of_what_came_and_went_are_told() {
        let before = tree(vec![node(
            "list",
            json!({}),
            vec![
                node("row-3", json!({"selected": false}), vec![]),
                node("save", json!({"enabled": false}), vec![]),
                node("old", json!({}), vec![node("in-old", json!({}), vec![])]),
            ],
        )]);
        let after = tree(vec![node(
            "list",
            json!({}),
            vec![
                node("row-3", json!({"selected": true}), vec![]),
                node("save", json!({}), vec![]),
                node("new", json!({"selected": true}), vec![node("in-new", json!({}), vec![])]),
            ],
        )]);
        assert_eq!(
            told(&before, &after),
            ["#row-3: selected false true", "#save: disabled true false", "added #new", "removed #old"]
        );
        assert_eq!(told(&after, &after), Vec::<String>::new());
    }

    #[test]
    fn a_node_is_followed_by_its_handle_and_without_one_by_its_place() {
        let row = |node_ref: Option<u64>, selected: bool| {
            let mut row = node("", json!({"selected": selected, "ref": node_ref}), vec![]);
            row.as_object_mut().unwrap().remove("id");
            row
        };
        let swapped = told(&tree(vec![row(Some(1), true), row(Some(2), false)]), &tree(vec![row(Some(2), false)]));
        assert_eq!(swapped, ["removed ListItem"], "the second row is still the second row");
        let placed =
            told(&tree(vec![row(None, false), row(None, false)]), &tree(vec![row(None, false), row(None, true)]));
        assert_eq!(placed, ["ListItem: selected false true"]);
    }
}
