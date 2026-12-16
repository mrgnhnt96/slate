//! When a GPUI window is idle: no frame waiting to be drawn, no animation
//! running, no node in its tree marked busy, and nothing the app marked as
//! loading ([`crate::loading`]).
//!
//! GPUI keeps whether a window needs a frame to itself, so Slate asks the
//! window for frames and counts the ones it draws. Asked the way the display
//! asks (without marking the window to redraw), a window draws only when
//! something is waiting: a view that changed, or a frame an animation asked
//! for. GPUI's record of the accessibility tree numbers every frame it
//! draws, so the count comes from there. A window asked twice, [`FRAME_GAP`]
//! apart, that draws neither time is still; one that draws again the second
//! time is animating.

use std::time::Duration;

use crate::tree::{NodeState, Tree};
use crate::wire::Busy;

/// The time between the two frames a look asks for: longer than GPUI's
/// 30 frames a second for a window that isn't key, so an animation's next
/// frame is due by the second ask.
pub const FRAME_GAP: Duration = Duration::from_millis(40);

/// The frames a window drew when asked: on the first ask, and from then on
/// until the second, [`FRAME_GAP`] later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Draws {
    pub first: u64,
    pub after: u64,
}

/// What keeps the window from being idle, from the frames it drew, its tree
/// and what the app is `loading`. Empty when it's idle.
pub fn reasons(draws: Draws, tree: &Tree, loading: &[String]) -> Vec<Busy> {
    let mut busy = Vec::new();
    if draws.after > 0 {
        busy.push(Busy::new(Busy::ANIMATION, "an animation is running"));
    } else if draws.first > 0 {
        busy.push(Busy::new(Busy::FRAME, "a frame was waiting to be drawn"));
    }
    for node in tree.all() {
        if node.state(NodeState::Busy) == Some(true) {
            busy.push(Busy::new(Busy::NODE, format!("{} is busy", node.describe())));
        }
    }
    for what in loading {
        busy.push(Busy::new(Busy::LOADING, format!("the app is loading {what}")));
    }
    busy
}

/// The message of a wait for idle that ran out: `still busy after 5000 ms:
/// an animation is running`.
pub fn still_busy(busy: &[Busy], timeout: u64) -> String {
    format!("still busy after {timeout} ms: {}", crate::wire::describe_busy(busy))
}

/// The number of the frame GPUI's record of the accessibility tree was
/// captured on, `"frame_number": 12` in its JSON. Read without parsing the
/// whole record, which holds every node.
pub fn frame_number(record: &str) -> Option<u64> {
    const KEY: &str = "\"frame_number\":";
    let at = record.find(KEY)? + KEY.len();
    let digits = record[at..].trim_start();
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    digits[..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Frame, Node};

    fn node(role: &str, label: &str, busy: Option<bool>) -> Node {
        Node {
            role: role.into(),
            label: Some(label.into()),
            frame: Frame { x: 0., y: 40., width: 100., height: 20. },
            busy,
            ..Node::default()
        }
    }

    #[test]
    fn a_still_window_with_nothing_busy_is_idle() {
        let tree = Tree { nodes: vec![node("Group", "Inbox", Some(false))] };
        assert!(reasons(Draws::default(), &tree, &[]).is_empty());
    }

    #[test]
    fn names_each_thing_still_busy() {
        let mut inbox = node("Group", "Inbox", None);
        inbox.children = vec![node("ProgressIndicator", "Loading", Some(true))];
        let tree = Tree { nodes: vec![inbox] };
        let busy = reasons(Draws { first: 1, after: 2 }, &tree, &["the avatars".into()]);
        let kinds: Vec<&str> = busy.iter().map(|busy| busy.kind.as_str()).collect();
        assert_eq!(kinds, [Busy::ANIMATION, Busy::NODE, Busy::LOADING]);
        assert_eq!(
            still_busy(&busy, 5000),
            "still busy after 5000 ms: an animation is running; \
             ProgressIndicator \"Loading\" at 0,40 is busy; the app is loading the avatars"
        );
    }

    #[test]
    fn a_frame_drawn_only_on_the_first_ask_was_waiting() {
        let busy = reasons(Draws { first: 1, after: 0 }, &Tree::default(), &[]);
        assert_eq!(busy, [Busy::new(Busy::FRAME, "a frame was waiting to be drawn")]);
    }

    #[test]
    fn reads_the_frame_number_from_gpuis_record() {
        let record = r#"{
          "root": "a",
          "frame": { "rendered_at": "2026-12-16T10:00:00.000+00:00", "frame_number": 42, "node_count": 3 },
          "nodes": {}
        }"#;
        assert_eq!(frame_number(record), Some(42));
        assert_eq!(frame_number(r#"{"frame":{"frame_number":7}}"#), Some(7));
        assert_eq!(frame_number(r#"{"frame": null}"#), None);
    }
}
