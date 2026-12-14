//! Selectors that pick one node of a tree, best first: what the inspector
//! offers to copy. Each is checked against the tree with slate's own
//! selectors, so every one listed finds the node.

use slate::select::Selector;
use slate::tree::{Node, Tree};

use serde::Serialize;

/// A selector that finds the node, and how many nodes it finds.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Ranked {
    pub selector: String,
    pub matches: usize,
    /// Why it's where it is in the list.
    pub note: &'static str,
}

/// The node at `path` (child indexes from the tree's top nodes).
pub fn node_at<'a>(tree: &'a Tree, path: &[usize]) -> Option<&'a Node> {
    let (first, rest) = path.split_first()?;
    let mut node = tree.nodes.get(*first)?;
    for index in rest {
        node = node.children.get(*index)?;
    }
    Some(node)
}

/// Up to `limit` selectors for the node at `path`, those that find it alone
/// first, then the steadiest: an id, a role and label, those scoped to an
/// ancestor's id, then picks by position.
pub fn rank(tree: &Tree, path: &[usize], limit: usize) -> Vec<Ranked> {
    let Some(node) = node_at(tree, path) else {
        return Vec::new();
    };
    let ancestors: Vec<&Node> = (1..path.len()).filter_map(|depth| node_at(tree, &path[..depth])).collect();
    // A hidden node, or one inside one, is found only by a part that says so.
    let hidden = node.hidden || ancestors.iter().any(|ancestor| ancestor.hidden);
    let flag = if hidden { "[hidden]" } else { "" };
    let role = role_word(&node.role);
    let mut candidates: Vec<(String, u8, &'static str)> = Vec::new();
    if let Some(id) = &node.id {
        candidates.push((format!("{}{flag}", id_selector(id)), 0, "its id"));
    }
    let labelled = node.label.as_deref().filter(|label| !label.trim().is_empty()).zip(role.as_deref());
    if let Some((label, role)) = labelled {
        candidates.push((format!("{role}{flag} {}", quoted(label)), 1, "its role and label"));
        if label.chars().count() > 40 {
            let start: String = label.chars().take(30).collect();
            candidates.push((format!("{role}{flag} ^{}", quoted(&start)), 2, "its role and how its label starts"));
        }
    }
    let valued = node.value.as_deref().filter(|value| !value.is_empty()).zip(role.as_deref());
    if let Some((value, role)) = valued {
        candidates.push((format!("{role}{flag}[value={}]", quoted(value)), 3, "its role and value"));
    }
    if let Some(role) = &role {
        candidates.push((format!("{role}{flag}"), 5, "its role"));
    }
    // The same, inside the nearest ancestor with an id.
    let scope = ancestors.iter().rev().find_map(|ancestor| ancestor.id.as_deref());
    if let Some(scope) = scope {
        let scoped: Vec<(String, u8, &'static str)> = candidates
            .iter()
            .filter(|(_, rank, _)| *rank > 0)
            .map(|(selector, rank, _)| {
                (format!("{selector} in {}", id_selector(scope)), rank + 1, "inside an ancestor's id")
            })
            .collect();
        candidates.extend(scoped);
    }
    // Each with what it sorts by: picks after the rest, a pick among fewer
    // first, then the steadier kind.
    let mut ranked: Vec<(Ranked, (bool, usize, u8))> = Vec::new();
    for (text, rank, note) in candidates {
        let Ok(selector) = Selector::parse(&text) else {
            continue;
        };
        let found = selector.select(tree);
        let Some(position) = found.iter().position(|found| std::ptr::eq(*found, node)) else {
            continue;
        };
        if found.len() > 1 {
            // Which of them it is, as a pick.
            let picked = format!("{text} nth {}", position + 1);
            if Selector::parse(&picked)
                .is_ok_and(|picked| picked.select(tree).first().is_some_and(|f| std::ptr::eq(*f, node)))
            {
                let found = Ranked { selector: picked, matches: 1, note: "by its place among those" };
                ranked.push((found, (true, found_count(&text, tree), rank)));
            }
        }
        ranked.push((Ranked { selector: text, matches: found.len(), note }, (false, 0, rank)));
    }
    ranked.sort_by_key(|(found, key)| (found.matches != 1, *key, found.selector.len()));
    ranked.dedup_by(|a, b| a.0.selector == b.0.selector);
    ranked.into_iter().take(limit).map(|(found, _)| found).collect()
}

fn found_count(text: &str, tree: &Tree) -> usize {
    Selector::parse(text).map_or(usize::MAX, |selector| selector.select(tree).len())
}

/// A role as a selector writes it: `TextInput` is `textinput`. None for a
/// role a selector can't name.
fn role_word(role: &str) -> Option<String> {
    // Slate sets macOS's `AX` aside when it matches a role.
    let role = role.strip_prefix("AX").unwrap_or(role);
    let word: String = role.chars().filter(|c| !c.is_whitespace() && *c != '-').flat_map(char::to_lowercase).collect();
    let fits = word.starts_with(|c: char| c.is_alphabetic()) && word.chars().all(|c| c.is_alphanumeric() || c == '_');
    fits.then_some(word)
}

/// `#send`, or `#"an id"` for an id a bare `#` can't hold.
fn id_selector(id: &str) -> String {
    let bare = !id.is_empty() && !id.chars().any(|c| c.is_whitespace() || "[]():,>+\"#=".contains(c));
    if bare { format!("#{id}") } else { format!("#{}", quoted(id)) }
}

/// Text in quotes, as a selector reads it.
fn quoted(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn tree() -> Tree {
        serde_json::from_value(serde_json::json!({"nodes": [{
            "role": "Window", "frame": {"x": 0, "y": 0, "width": 800, "height": 600}, "enabled": true, "focused": false,
            "children": [
                {"role": "Group", "id": "toolbar", "frame": {"x": 0, "y": 0, "width": 800, "height": 40}, "enabled": true,
                 "focused": false, "children": [
                    {"role": "Button", "label": "Send", "frame": {"x": 0, "y": 0, "width": 60, "height": 40},
                     "enabled": true, "focused": false},
                    {"role": "Button", "label": "Send", "frame": {"x": 60, "y": 0, "width": 60, "height": 40},
                     "enabled": true, "focused": false}
                ]},
                {"role": "Button", "label": "Send", "frame": {"x": 0, "y": 50, "width": 60, "height": 40},
                 "enabled": true, "focused": false},
                {"role": "TextInput", "id": "to field", "value": "ann", "frame": {"x": 0, "y": 100, "width": 200, "height": 30},
                 "enabled": true, "focused": true},
                {"role": "Label", "label": "Gone", "hidden": true, "frame": {"x": 0, "y": 0, "width": 0, "height": 0},
                 "enabled": true, "focused": false}
            ]
        }]}))
        .unwrap()
    }

    fn selectors(path: &[usize]) -> Vec<(String, usize)> {
        rank(&tree(), path, 10).into_iter().map(|found| (found.selector, found.matches)).collect()
    }

    #[test]
    fn an_id_comes_first_and_is_quoted_when_it_must_be() {
        let found = selectors(&[0, 2]);
        assert_eq!(found[0], (r#"#"to field""#.to_owned(), 1));
        assert!(found.contains(&(r#"textinput[value="ann"]"#.to_owned(), 1)), "{found:?}");
    }

    #[test]
    fn a_shared_label_is_scoped_then_picked() {
        let found = selectors(&[0, 0, 1]);
        assert_eq!(found[0], (r#"button "Send" in #toolbar nth 2"#.to_owned(), 1), "{found:?}");
        assert!(found.contains(&(r#"button "Send""#.to_owned(), 3)), "{found:?}");
        // Every one listed finds the node.
        let tree = tree();
        let node = node_at(&tree, &[0, 0, 1]).unwrap();
        for (text, _) in &found {
            let picked = Selector::parse(text).unwrap().select(&tree);
            assert!(picked.iter().any(|found| std::ptr::eq(*found, node)), "{text}");
        }
    }

    #[test]
    fn the_one_send_outside_the_toolbar_is_last_of_three() {
        let found = selectors(&[0, 1]);
        assert_eq!(found[0], (r#"button "Send" nth 3"#.to_owned(), 1), "{found:?}");
    }

    #[test]
    fn a_hidden_node_is_found_by_saying_so() {
        let found = selectors(&[0, 3]);
        assert_eq!(found[0], (r#"label[hidden] "Gone""#.to_owned(), 1), "{found:?}");
    }

    #[test]
    fn a_path_that_isnt_there_finds_nothing() {
        assert!(selectors(&[0, 9]).is_empty());
        assert!(selectors(&[]).is_empty());
    }
}
