//! A state check's look at the pixels: `expect <node> is <state>` after the
//! step that changed that state passes only when the node's area looks
//! different from before that step (`docs/visible-state.md#a-state-change-has-to-show`).
//! The tree saying it changed isn't enough: a person has to be able to see
//! it.
//!
//! Just before each step that acts on the app, the runner keeps a shot of
//! the window and the tree ([`Befores::take`]). A state check finds the
//! latest of those steps whose tree had the node with another value of the
//! state ([`Befores::change`]), crops the node from that step's shot and
//! from a fresh one, and counts the area changed when the crops differ in
//! size or a pixel differs by more than [`TOLERANCE`] in a channel. The
//! check is loose: changed or not, with no look to match.
//!
//! When there's nothing to compare (the node had the state when the test
//! began, came into the tree with it, the selector picked none or several
//! before the step, or the app takes no shot), the check is on the tree
//! alone, and says so ([`Judged::tree_only`]).
//!
//! The same shots and trees tell the run report what each acting step
//! changed: the app before the next one, or at the test's end, is the app
//! after it ([`Befores::finish`]).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use image::RgbaImage;
use slate::check::{self, Check, Miss};
use slate::steps::{POLL, Step, Until};
use slate::tree::{Frame, Node, NodeState, Target, Tree};
use slate::wire::Info;

use crate::changes::{self, Difference, Key};
use crate::client::{Client, Png};
use crate::remote;
use crate::report::{ChangeKind, NodeChange, Problem, Saved, SavedKind, StateChange, StepReport};

/// How far a pixel's red, green, blue or alpha may move, of 255, before the
/// area counts as changed: `compare`'s default tolerance.
pub const TOLERANCE: u8 = 8;

/// The most steps' shots kept back. A state changed further back than that
/// is checked on the tree alone.
const KEPT: usize = 64;

/// The app just before a step that acted on it.
struct Before {
    /// The step's number in the report.
    index: usize,
    /// The step, as the report names it: `click "row-3"`.
    step: String,
    /// Where it's written: `line 2`, or `line 2 of helpers.slate`.
    place: String,
    /// None when the tree couldn't be read: no change is found past it.
    tree: Option<Tree>,
    /// None when the app takes no shot.
    shot: Option<Png>,
}

/// What the app looked like before each step that acted on it, the latest
/// last.
#[derive(Default)]
pub struct Befores {
    list: VecDeque<Before>,
    /// What each step did, for the report: its number, then the node's key
    /// for one that changed state.
    changes: Vec<(usize, Option<Key>, NodeChange)>,
    /// The changes a state check failed on, and the check's step number.
    failed: Vec<(Pair, usize)>,
    /// Crops that couldn't be saved.
    warnings: Vec<String>,
}

/// A state one step changed on one node.
#[derive(Debug)]
pub struct Pair {
    step: usize,
    node: Key,
    state: NodeState,
}

/// Where a test's files go: its folder, and the run folder it's in.
#[derive(Clone, Copy)]
pub struct Folders<'a> {
    pub dir: &'a Path,
    pub out: &'a Path,
}

impl Befores {
    /// Shoots the app and reads its tree just before `step` plays. A step
    /// the app plays with the pointer has the pointer moved to its place
    /// first, when the server hovers, so the hover it leaves doesn't count
    /// as its change. A shot or tree that can't be had leaves the step to be
    /// judged on the tree alone. `index` is the step's number in the report,
    /// and what the step before this one changed is noted.
    pub fn take(&mut self, client: &Client, info: &Info, step: &Step, place: String, index: usize, folders: Folders) {
        if let Some(at) = step.pointer_place()
            && info.does("hover")
            && let Ok(body) = serde_json::to_value(Step::Hover(at.clone()))
        {
            let _ = remote::act(client, &body);
        }
        let tree = client.tree().ok().map(|answer| answer.tree());
        let shot = tree.as_ref().and_then(|_| client.shot().ok());
        self.note(tree.as_ref(), shot.as_ref(), folders);
        if self.list.len() == KEPT {
            self.list.pop_front();
        }
        self.list.push_back(Before { index, step: step.describe(), place, tree, shot });
    }

    /// Notes what the last step changed, `tree` and `shot` being the app
    /// after it.
    fn note(&mut self, tree: Option<&Tree>, shot: Option<&Png>, folders: Folders) {
        let Some(last) = self.list.back() else {
            return;
        };
        let (Some(was), Some(tree)) = (&last.tree, tree) else {
            return;
        };
        for (at, difference) in changes::between(was, tree).into_iter().enumerate() {
            let (key, change) = match difference {
                Difference::States { key, before, after, states } => {
                    let mut save = |shot: Option<&Png>, node: &Node, part: &str| {
                        let name = format!("step-{}-change-{}-{part}.png", last.index, at + 1);
                        let path = folders.dir.join(name);
                        // A node scrolled out of sight has something else in
                        // its place.
                        let image = crop(shot.filter(|_| !node.clipped)?, &node.frame);
                        let saved = image.and_then(|image| match image.width() * image.height() {
                            0 => Ok(false),
                            _ => save_png(&image, &path).map(|()| true),
                        });
                        match saved {
                            Ok(saved) => saved.then(|| Saved::new(SavedKind::Shot, folders.out, &path).path),
                            Err(problem) => {
                                self.warnings.push(problem.message);
                                None
                            }
                        }
                    };
                    let change = NodeChange {
                        node: changes::name(after),
                        change: ChangeKind::State,
                        states: states
                            .into_iter()
                            .map(|(state, from, to)| StateChange {
                                state: state.name().into(),
                                from,
                                to,
                                failed_step: None,
                            })
                            .collect(),
                        before: save(last.shot.as_ref(), before, "before"),
                        after: save(shot, after, "after"),
                    };
                    (Some(key), change)
                }
                Difference::Added(node) => (None, came_or_went(node, ChangeKind::Added)),
                Difference::Removed(node) => (None, came_or_went(node, ChangeKind::Removed)),
            };
            self.changes.push((last.index, key, change));
        }
    }

    /// Marks the change a state check at step `index` failed on.
    pub fn failed(&mut self, pair: Pair, index: usize) {
        self.failed.push((pair, index));
    }

    /// Notes what the last step changed, from the app as the test leaves it,
    /// and puts every step's changes in its report.
    pub fn finish(mut self, client: &Client, folders: Folders, steps: &mut [StepReport], warnings: &mut Vec<String>) {
        if !self.list.is_empty() {
            let tree = client.tree().ok().map(|answer| answer.tree());
            let shot = tree.as_ref().and_then(|_| client.shot().ok());
            self.note(tree.as_ref(), shot.as_ref(), folders);
        }
        for (pair, index) in &self.failed {
            let states = self
                .changes
                .iter_mut()
                .filter(|(step, key, _)| *step == pair.step && key.as_ref() == Some(&pair.node))
                .flat_map(|(.., change)| &mut change.states);
            for state in states.filter(|state| state.state == pair.state.name()) {
                state.failed_step = Some(*index);
            }
        }
        for (index, _, change) in self.changes {
            if let Some(step) = steps.iter_mut().find(|step| step.index == index) {
                step.changes.push(change);
            }
        }
        warnings.append(&mut self.warnings);
    }

    /// The latest step whose tree from before it had `target`'s node with
    /// another value of `state` than `now`, and the node then. None when
    /// there's nothing to compare: the node had `now` since the first step
    /// kept, or the selector picks no node or several in a tree from before.
    fn change(&self, target: &Target, state: NodeState, now: Option<bool>) -> Option<(&Before, &Node)> {
        for before in self.list.iter().rev() {
            let found = before.tree.as_ref()?.matching(target);
            let [node] = found.as_slice() else {
                return None;
            };
            if node.state(state) != now {
                return Some((before, node));
            }
        }
        None
    }
}

/// How a state check came out.
#[derive(Debug)]
enum Judgement {
    /// The tree holds it, and the node's area changed, or with `tree_only`
    /// there was nothing to compare.
    Holds { tree_only: bool },
    /// The tree doesn't hold it.
    Miss(Miss),
    /// The tree holds it but a person couldn't see it: the node is out of
    /// view, or its area looks the same as before the step that changed it
    /// (the two crops, before and now).
    Unseen { reason: String, crops: Option<(RgbaImage, RgbaImage)>, pair: Option<Pair> },
}

/// What a state `expect` or `wait for` did: the crops it saved when it
/// failed, and whether it checked the tree alone.
#[derive(Debug, Default)]
pub struct Judged {
    pub saved: Vec<(SavedKind, PathBuf)>,
    pub problem: Option<Problem>,
    pub tree_only: bool,
    /// The change the check failed on, when the tree held the state.
    pub pair: Option<Pair>,
}

/// Checks `check`, a state an `is` checks ([`Check::tree_state`]), once.
/// A failure saves the crops in `out` as `<name>-before.png` and
/// `<name>-after.png`.
pub fn expect(client: &Client, befores: &Befores, check: &Check, out: &Path, name: &str) -> Judged {
    match judge(client, befores, check) {
        Ok(judgement) => judged(judgement, None, out, name),
        Err(problem) => Judged { problem: Some(problem), ..Judged::default() },
    }
}

/// Waits until the tree holds `until`'s state and the node's area has
/// changed, looking every [`POLL`]. Run out of time, it fails as
/// [`expect`] does, with the last crops it took.
pub fn wait(client: &Client, befores: &Befores, until: &Until, out: &Path, name: &str) -> Judged {
    let check = until.check();
    let deadline = Instant::now() + Duration::from_millis(until.timeout);
    loop {
        let judgement = match judge(client, befores, &check) {
            Ok(judgement) => judgement,
            Err(problem) => return Judged { problem: Some(problem), ..Judged::default() },
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if matches!(judgement, Judgement::Holds { .. }) || left.is_zero() {
            return judged(judgement, Some(until.timeout), out, name);
        }
        std::thread::sleep(left.min(POLL));
    }
}

/// The judgement as the runner tells it: a wait's miss says how long it
/// waited.
fn judged(judgement: Judgement, waited: Option<u64>, out: &Path, name: &str) -> Judged {
    let after = |reason: String| match waited {
        Some(ms) => format!("{reason} after {ms} ms"),
        None => reason,
    };
    match judgement {
        Judgement::Holds { tree_only } => Judged { tree_only, ..Judged::default() },
        Judgement::Miss(miss) => Judged {
            problem: Some(Problem::failure(match waited {
                Some(ms) => miss.after(ms),
                None => miss.to_string(),
            })),
            ..Judged::default()
        },
        Judgement::Unseen { reason, crops, pair } => {
            let mut saved = Vec::new();
            let mut problem = Problem::failure(after(reason));
            if let Some((before, now)) = crops {
                for (image, part) in [(before, "before"), (now, "after")] {
                    let path = out.join(format!("{name}-{part}.png"));
                    match save_png(&image, &path) {
                        Ok(()) => saved.push((SavedKind::Shot, path)),
                        Err(error) => problem = error,
                    }
                }
            }
            Judged { saved, problem: Some(problem), tree_only: false, pair }
        }
    }
}

/// Checks a state against the tree now, and when the tree holds it and a
/// step before changed it, the node's area against that step's shot.
fn judge(client: &Client, befores: &Befores, check: &Check) -> Result<Judgement, Problem> {
    let Some((state, _)) = check.tree_state() else {
        unreachable!("a state check: {}", check.describe());
    };
    let tree = client.tree()?.tree();
    if let Err(miss) = check.evaluate(&tree) {
        return Ok(Judgement::Miss(miss));
    }
    let node = tree.find(&check.node).map_err(Problem::failure)?;
    let tree_only = Ok(Judgement::Holds { tree_only: true });
    let Some((before, was)) = befores.change(&check.node, state, node.state(state)) else {
        return tree_only;
    };
    let Some(then) = &before.shot else {
        return tree_only;
    };
    let said = format!("{} in the tree", check.describe());
    let pair = || changes::key_of(&tree, node).map(|key| Pair { step: before.index, node: key, state });
    if !check::shows(&tree, node) {
        let reason = format!("{said}, but it's out of view");
        return Ok(Judgement::Unseen { reason, crops: None, pair: pair() });
    }
    let now = match client.shot() {
        Ok(now) => now,
        Err(failure) if matches!(failure.code(), Some("unsupported" | "no_endpoint")) => return tree_only,
        Err(failure) => return Err(failure.into()),
    };
    let (then, now) = (crop(then, &was.frame)?, crop(&now, &node.frame)?);
    if changed(&then, &now) {
        return Ok(Judgement::Holds { tree_only: false });
    }
    Ok(Judgement::Unseen {
        reason: format!("{said}, but its area looks the same as before `{}` ({})", before.step, before.place),
        crops: Some((then, now)),
        pair: pair(),
    })
}

fn came_or_went(node: &Node, change: ChangeKind) -> NodeChange {
    NodeChange { node: changes::name(node), change, states: Vec::new(), before: None, after: None }
}

fn save_png(image: &RgbaImage, path: &Path) -> Result<(), Problem> {
    image
        .save_with_format(path, image::ImageFormat::Png)
        .map_err(|error| Problem::error(format!("writing {}: {error}", path.display())))
}

/// The pixels of a shot that `frame` (points) covers, any part of one
/// included, in the shot's own pixels.
fn crop(shot: &Png, frame: &Frame) -> Result<RgbaImage, Problem> {
    let image = image::load_from_memory(&shot.bytes)
        .map_err(|error| Problem::error(format!("the shot isn't a PNG: {error}")))?
        .into_rgba8();
    let scale = shot.scale.unwrap_or(1.);
    let clamp = |value: f32, most: u32| (value.max(0.) as u32).min(most);
    let (x, y) = (clamp((frame.x * scale).floor(), image.width()), clamp((frame.y * scale).floor(), image.height()));
    let right = clamp(((frame.x + frame.width) * scale).ceil(), image.width());
    let bottom = clamp(((frame.y + frame.height) * scale).ceil(), image.height());
    let (width, height) = (right.saturating_sub(x), bottom.saturating_sub(y));
    Ok(image::imageops::crop_imm(&image, x, y, width, height).to_image())
}

/// Whether the area changed: a different size, or a pixel that moved past
/// [`TOLERANCE`] in a channel, see-through ones included, so a mark drawn
/// where nothing was counts.
fn changed(then: &RgbaImage, now: &RgbaImage) -> bool {
    then.dimensions() != now.dimensions()
        || then.pixels().zip(now.pixels()).any(|(a, b)| a.0.iter().zip(b.0).any(|(a, b)| a.abs_diff(b) > TOLERANCE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use slate::check::{Condition, State};

    fn png(image: &RgbaImage, scale: Option<f32>) -> Png {
        let mut bytes = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        Png { bytes, scale }
    }

    fn tree(selected: Option<bool>, rows: usize) -> Tree {
        let row = |at: usize| {
            serde_json::json!({
                "ref": at, "role": "ListItem", "id": "row", "selected": selected,
                "frame": {"x": 0.0, "y": 0.0, "width": 2.0, "height": 2.0},
                "enabled": true, "focused": false, "children": []
            })
        };
        let nodes: Vec<_> = (0..rows).map(row).collect();
        Tree { nodes: serde_json::from_value(serde_json::Value::Array(nodes)).unwrap() }
    }

    fn before(tree: Option<Tree>) -> Before {
        Before { index: 1, step: "click \"row\"".into(), place: "line 1".into(), tree, shot: None }
    }

    #[test]
    fn the_change_is_the_latest_step_with_another_value_before_it() {
        let target = Target::Id("row".into());
        let befores = Befores {
            list: [Some(false), Some(true), Some(true)]
                .into_iter()
                .enumerate()
                .map(|(at, selected)| Before { place: format!("line {at}"), ..before(Some(tree(selected, 1))) })
                .collect(),
            ..Befores::default()
        };
        let (found, node) = befores.change(&target, NodeState::Selected, Some(true)).unwrap();
        assert_eq!((found.place.as_str(), node.selected), ("line 0", Some(false)));
        assert_eq!(befores.change(&target, NodeState::Selected, Some(false)).unwrap().0.place, "line 2");
    }

    #[test]
    fn nothing_to_compare_when_the_state_was_there_from_the_start_or_the_node_was_not() {
        let target = Target::Id("row".into());
        let had = Befores { list: [before(Some(tree(Some(true), 1)))].into(), ..Befores::default() };
        assert!(had.change(&target, NodeState::Selected, Some(true)).is_none());
        for list in [[before(Some(tree(Some(false), 0)))], [before(Some(tree(Some(false), 2)))], [before(None)]] {
            let befores = Befores { list: list.into(), ..Befores::default() };
            assert!(befores.change(&target, NodeState::Selected, Some(true)).is_none());
        }
        // A node that came into the tree with the state: the app gave it none before.
        let came = Befores { list: [before(Some(tree(None, 1)))].into(), ..Befores::default() };
        assert!(came.change(&target, NodeState::Selected, Some(true)).is_some());
    }

    #[test]
    fn a_crop_is_the_frame_in_the_shots_own_pixels() {
        let mut image = RgbaImage::from_pixel(8, 6, Rgba([0, 0, 0, 255]));
        image.put_pixel(4, 2, Rgba([255, 0, 0, 255]));
        let frame = Frame { x: 2., y: 1., width: 1.5, height: 1. };
        let cut = crop(&png(&image, Some(2.)), &frame).unwrap();
        assert_eq!(cut.dimensions(), (3, 2));
        assert_eq!(cut.get_pixel(0, 0), &Rgba([255, 0, 0, 255]));
        let out = Frame { x: 10., y: 10., width: 5., height: 5. };
        assert_eq!(crop(&png(&image, None), &out).unwrap().dimensions(), (0, 0));
    }

    #[test]
    fn an_area_changed_past_the_tolerance_or_in_size_or_where_nothing_was() {
        let grey = RgbaImage::from_pixel(3, 3, Rgba([100, 100, 100, 255]));
        let mut near = grey.clone();
        near.put_pixel(1, 1, Rgba([108, 92, 100, 255]));
        assert!(!changed(&grey, &near));
        near.put_pixel(1, 1, Rgba([109, 100, 100, 255]));
        assert!(changed(&grey, &near));
        assert!(changed(&grey, &RgbaImage::from_pixel(3, 2, Rgba([100, 100, 100, 255]))));
        let clear = RgbaImage::new(2, 2);
        let mut marked = clear.clone();
        marked.put_pixel(0, 0, Rgba([0, 0, 0, 255]));
        assert!(changed(&clear, &marked));
    }

    #[test]
    fn is_enabled_checks_disabled_turned_around() {
        let check = |state, not| Check { node: Target::Id("row".into()), condition: Condition::Is { state, not } };
        assert_eq!(check(State::Enabled, false).tree_state(), Some((NodeState::Disabled, false)));
        assert_eq!(check(State::Selected, true).tree_state(), Some((NodeState::Selected, false)));
        assert_eq!(check(State::Visible, false).tree_state(), None);
    }
}
