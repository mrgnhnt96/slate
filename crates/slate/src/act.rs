//! Plays the steps that act on a place or a node: clicks, hovers, long
//! presses, scrolls, drags and file drops through the pointer, and presses,
//! focus, values and choices through accessibility.
//!
//! A drag in stages (`press_at`, `move_to`, `release`) keeps the held button
//! between steps, so the steps between them see the app mid-drag.
//!
//! A step on a node finds it in the accessibility tree first. A pointer step
//! puts the pointer on it, draws, and looks again: a node that moved in the
//! meantime (it went stale) is found again and aimed at once more, but only
//! while its selector still picks exactly one node. A press the node turns
//! down, or a value it doesn't show, is tried once more the same way.
//!
//! Pointer events over a native view the app laid over GPUI's (a web view)
//! go to that view as AppKit events (`native`), as `drive` does for clicks.

use std::cell::RefCell;
use std::path::Path;
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyWindowHandle, AsyncApp, ExternalPaths, FileDropEvent, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, ScrollWheelEvent, TouchPhase, point, px,
};

use crate::drive::{dispatch, frame, play_input, read_tree, wait_for_node};
use crate::steps::{
    At, Choose, Click, Drag, Edge, FileDrop, LongPress, MoveTo, NodeValue, Place, Point, PressAt, SETTLE, Scroll, Step,
    Until, drag_point,
};
use crate::tree::{Node, Target, Tree};

/// Where a place is in the window now.
async fn locate(handle: AnyWindowHandle, place: &Place, cx: &mut AsyncApp) -> Result<Point, String> {
    match place {
        Place::Point(at) => Ok(*at),
        Place::Node { node, at } => read_tree(handle, cx, |tree| Ok(spot(tree.find_shown(node)?, *at))).await,
    }
}

/// The point `at` means in a node: its middle when it doesn't say.
fn spot(node: &Node, at: Option<At>) -> Point {
    match at {
        Some(at) => at.point(&node.frame),
        None => {
            let (x, y) = node.frame.center();
            Point { x, y }
        }
    }
}

/// Puts the pointer on a place, and answers where it is. For a node, draws
/// and looks again: one that moved is aimed at once more.
async fn aim(handle: AnyWindowHandle, place: &Place, cx: &mut AsyncApp) -> Result<Point, String> {
    let at = locate(handle, place, cx).await?;
    play_input(handle, &Step::Move(at), cx)?;
    let Place::Node { node, at: within } = place else {
        return Ok(at);
    };
    frame(handle, cx).await;
    let moved = read_tree(handle, cx, |tree| {
        let found = tree.find_shown(node).map_err(|problem| format!("the node went stale: {problem}"))?;
        let now = spot(found, *within);
        Ok(((now.x - at.x).abs() > 0.5 || (now.y - at.y).abs() > 0.5).then_some(now))
    })
    .await?;
    let Some(now) = moved else {
        return Ok(at);
    };
    play_input(handle, &Step::Move(now), cx)?;
    frame(handle, cx).await;
    Ok(now)
}

/// A click on a place: on a node, at the point it picks in it.
pub(crate) async fn click(handle: AnyWindowHandle, click: &Click, cx: &mut AsyncApp) -> Result<(), String> {
    let at = match &click.place {
        Place::Point(at) => *at,
        place => aim(handle, place, cx).await?,
    };
    play_input(handle, &Step::Click(Click { place: Place::Point(at), ..click.clone() }), cx)
}

/// The pointer moving onto a place.
pub(crate) async fn hover(handle: AnyWindowHandle, place: &Place, cx: &mut AsyncApp) -> Result<(), String> {
    aim(handle, place, cx).await.map(drop)
}

/// The pointer leaving a node, and the window, so nothing shows hovered.
pub(crate) async fn unhover(handle: AnyWindowHandle, target: &Target, cx: &mut AsyncApp) -> Result<(), String> {
    let (x, y) = read_tree(handle, cx, |tree| Ok(tree.find(target)?.frame.center())).await?;
    #[cfg(target_os = "macos")]
    if let Some(native) = crate::native::at(handle, x, y, cx)? {
        native.mouse(crate::mac::Mouse::Moved, -1., -1., 0, 0);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (x, y);
    let position = point(px(-1.), px(-1.));
    let modifiers = Modifiers::default();
    dispatch(handle, PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers }), cx)?;
    dispatch(handle, PlatformInput::MouseExited(MouseExitEvent { position, pressed_button: None, modifiers }), cx)
}

/// The left button, held at a place through a press and a drag. Over a
/// native view it goes to the view.
enum Pointer {
    Gpui(Modifiers),
    #[cfg(target_os = "macos")]
    Native(crate::mac::Native, usize),
}

#[derive(Clone, Copy)]
enum Motion {
    Down,
    Drag,
    Up,
}

impl Pointer {
    fn at(handle: AnyWindowHandle, at: Point, modifiers: Option<&str>, cx: &mut AsyncApp) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        if let Some(native) = crate::native::at(handle, at.x, at.y, cx)? {
            return Ok(Pointer::Native(native, crate::native::flags(modifiers)?));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (handle, at, &cx);
        Ok(Pointer::Gpui(crate::drive::modifiers(modifiers)?))
    }

    fn send(&self, handle: AnyWindowHandle, motion: Motion, at: Point, cx: &mut AsyncApp) -> Result<(), String> {
        match self {
            #[cfg(target_os = "macos")]
            Pointer::Native(native, flags) => {
                use crate::mac::Mouse;
                let kind = match motion {
                    Motion::Down => Mouse::Down,
                    Motion::Drag => Mouse::Dragged,
                    Motion::Up => Mouse::Up,
                };
                native.mouse(kind, at.x, at.y, *flags, 1);
                Ok(())
            }
            Pointer::Gpui(modifiers) => {
                let (button, position, modifiers) = (MouseButton::Left, point(px(at.x), px(at.y)), *modifiers);
                let event = match motion {
                    Motion::Down => PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    }),
                    Motion::Drag => {
                        PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(button), modifiers })
                    }
                    Motion::Up => PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }),
                };
                dispatch(handle, event, cx)
            }
        }
    }
}

/// A pause, then a frame.
async fn pause(handle: AnyWindowHandle, time: Duration, cx: &mut AsyncApp) {
    cx.background_executor().timer(time).await;
    crate::app::present(handle, cx);
}

/// The left button held on a place, the window drawing as it's held.
pub(crate) async fn long_press(handle: AnyWindowHandle, press: &LongPress, cx: &mut AsyncApp) -> Result<(), String> {
    let at = aim(handle, &press.place, cx).await?;
    let pointer = Pointer::at(handle, at, None, cx)?;
    pointer.send(handle, Motion::Down, at, cx)?;
    let until = Instant::now() + Duration::from_millis(press.duration);
    while Instant::now() < until {
        frame(handle, cx).await;
    }
    pointer.send(handle, Motion::Up, at, cx)
}

/// Presses the left button at `from`, moves the pointer to `to` (or by `by`)
/// with it held, drawing a frame after each move so drag handlers registered
/// on the way see the next one, and releases it there. A node to drag to is
/// found once the drag has started, since one can show only then.
pub(crate) async fn drag(handle: AnyWindowHandle, drag: &Drag, cx: &mut AsyncApp) -> Result<(), String> {
    let from = aim(handle, &drag.from, cx).await?;
    let pointer = Pointer::at(handle, from, drag.modifiers.as_deref(), cx)?;
    pointer.send(handle, Motion::Down, from, cx)?;
    pause(handle, drag.frame(), cx).await;
    let to = match (&drag.to, drag.by) {
        (Some(to), _) => locate(handle, to, cx).await,
        (None, Some(by)) => Ok(Point { x: from.x + by.x, y: from.y + by.y }),
        (None, None) => Err("the drag has nowhere to go".into()),
    };
    let to = match to {
        Ok(to) => to,
        Err(problem) => {
            pointer.send(handle, Motion::Up, from, cx)?;
            return Err(problem);
        }
    };
    for index in 1..=drag.moves {
        pointer.send(handle, Motion::Drag, drag_point(from, to, index, drag.moves), cx)?;
        pause(handle, drag.frame(), cx).await;
    }
    pointer.send(handle, Motion::Up, to, cx)
}

/// The left button a `press_at` holds down, until a `release`: the window
/// it went down in, how it goes there, and where the pointer is now.
struct Held {
    handle: AnyWindowHandle,
    pointer: Pointer,
    at: Point,
}

thread_local! {
    static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

/// Whether a `press_at` holds the button down.
pub(crate) fn holding() -> bool {
    HELD.with_borrow(Option::is_some)
}

const HELD_DOWN: &str = "the button is held down from a press; release it first";

/// An error for a pointer step that presses the button itself while a
/// `press_at` holds it.
pub(crate) fn not_held() -> Result<(), String> {
    if holding() { Err(HELD_DOWN.into()) } else { Ok(()) }
}

/// The left button pressed on a place and held, until a `release`.
pub(crate) async fn press_at(handle: AnyWindowHandle, press: &PressAt, cx: &mut AsyncApp) -> Result<(), String> {
    not_held()?;
    let at = aim(handle, &press.place, cx).await?;
    let pointer = Pointer::at(handle, at, press.modifiers.as_deref(), cx)?;
    pointer.send(handle, Motion::Down, at, cx)?;
    HELD.set(Some(Held { handle, pointer, at }));
    Ok(())
}

/// The pointer moving to a place: with the button held, in `moves` moves,
/// a frame after each, as a drag's; else onto it, as a hover.
pub(crate) async fn move_to(handle: AnyWindowHandle, to: &MoveTo, cx: &mut AsyncApp) -> Result<(), String> {
    let Some(from) = HELD.with_borrow(|held| held.as_ref().map(|held| held.at)) else {
        return aim(handle, &to.place, cx).await.map(drop);
    };
    let target = locate(handle, &to.place, cx).await?;
    for index in 1..=to.moves {
        let at = drag_point(from, target, index, to.moves);
        let Some(held) = HELD.take() else {
            return Err("the button was let go mid-move".into());
        };
        let sent = held.pointer.send(held.handle, Motion::Drag, at, cx);
        HELD.set(Some(Held { at, ..held }));
        sent?;
        pause(handle, to.frame(), cx).await;
    }
    Ok(())
}

/// Lets go of the button a `press_at` holds, where the pointer is.
pub(crate) fn release(cx: &mut AsyncApp) -> Result<(), String> {
    let held = HELD.take().ok_or("nothing is held down to release; press a place first")?;
    held.pointer.send(held.handle, Motion::Up, held.at, cx)
}

/// How far a scroll `to` an edge goes: past any content's end, which the
/// scroll area stops at.
const TO_THE_EDGE: f32 = 100_000.;

/// A scroll over a place by points, ticks or to an edge, or until a node
/// shows.
pub(crate) async fn scroll(handle: AnyWindowHandle, scroll: &Scroll, cx: &mut AsyncApp) -> Result<(), String> {
    if let Some(target) = &scroll.until {
        return scroll_until(handle, scroll, target, cx).await;
    }
    let place = scroll.place.as_ref().ok_or("a scroll needs a place to scroll over")?;
    let at = aim(handle, place, cx).await?;
    let delta = match (scroll.ticks, scroll.to) {
        // GPUI's wheel delta moves the content: down the page is negative.
        (Some(ticks), _) => ScrollDelta::Lines(point(0., -ticks)),
        (None, Some(Edge::Top)) => pixels(0., -TO_THE_EDGE),
        (None, Some(Edge::Bottom)) => pixels(0., TO_THE_EDGE),
        (None, Some(Edge::Left)) => pixels(-TO_THE_EDGE, 0.),
        (None, Some(Edge::Right)) => pixels(TO_THE_EDGE, 0.),
        (None, None) => pixels(scroll.dx, scroll.dy),
    };
    wheel(handle, at, delta, cx)
}

fn pixels(dx: f32, dy: f32) -> ScrollDelta {
    ScrollDelta::Pixels(point(px(-dx), px(-dy)))
}

fn wheel(handle: AnyWindowHandle, at: Point, delta: ScrollDelta, cx: &mut AsyncApp) -> Result<(), String> {
    let event = ScrollWheelEvent {
        position: point(px(at.x), px(at.y)),
        delta,
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    };
    dispatch(handle, PlatformInput::ScrollWheel(event), cx)
}

/// What a scroll `until` sees on one look.
enum Look {
    /// The node shows in its scroll area.
    Shown,
    /// The node is there but out of view: scroll `by` to bring its middle to
    /// the area's. `seen` is where it is now.
    Toward { at: Point, by: Point, seen: (f32, f32) },
    /// The node isn't there yet: scroll `by` a stride and look again.
    /// `seen` is where everything is now.
    Search { at: Point, by: Point, seen: Vec<(f32, f32)> },
}

/// Scrolls until the node shows in the area it's in: straight to it once
/// it's in the tree, a stride at a time (80% of the area, or `dy`/`dx`)
/// while it isn't, back the other way once the area stops moving, and
/// fails once it stops moving that way too.
async fn scroll_until(
    handle: AnyWindowHandle,
    scroll: &Scroll,
    target: &Target,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let start = Instant::now();
    let timeout = Duration::from_millis(scroll.timeout);
    let mut back = false;
    let mut last_node = None;
    let mut last_search: Option<Vec<(f32, f32)>> = None;
    loop {
        crate::app::present(handle, cx);
        let look = read_tree(handle, cx, |tree| look(tree, scroll, target, back)).await?;
        let (at, by) = match look {
            Look::Shown => return Ok(()),
            Look::Toward { at, by, seen } => {
                if last_node == Some(seen) {
                    return Err(format!("{} is out of view and scrolling doesn't bring it in", target.describe()));
                }
                last_node = Some(seen);
                (at, by)
            }
            Look::Search { at, by, seen } => {
                if last_search.as_ref() == Some(&seen) {
                    if back {
                        return Err(format!("scrolled both ways and no node is {}", target.describe()));
                    }
                    back = true;
                    last_search = None;
                    continue;
                }
                last_search = Some(seen);
                (at, by)
            }
        };
        if start.elapsed() >= timeout {
            return Err(format!("{} didn't scroll into view in {} ms", target.describe(), scroll.timeout));
        }
        wheel(handle, at, pixels(by.x, by.y), cx)?;
        pause(handle, SETTLE, cx).await;
    }
}

fn look(tree: &Tree, scroll: &Scroll, target: &Target, back: bool) -> Result<Look, String> {
    let found = if tree.count(target) == 0 { None } else { Some(tree.find(target)?) };
    let window = tree.nodes.first().map(|window| window.frame).unwrap_or_default();
    let area = match &scroll.place {
        Some(Place::Node { node, .. }) => Some(tree.find_shown(node)?),
        Some(Place::Point(at)) => {
            tree.all().into_iter().rfind(|node| node.scrolls() && node.frame.contains((at.x, at.y)))
        }
        None => match found {
            Some(node) => tree.scroll_area_of(node),
            None => match tree.scroll_areas().as_slice() {
                [area] => Some(*area),
                areas => {
                    return Err(format!(
                        "no node is {} yet, and the window has {} scroll areas: say which to scroll over with node",
                        target.describe(),
                        areas.len()
                    ));
                }
            },
        },
    };
    let view = area.map_or(window, |area| area.frame.intersect(&window));
    let at = match (&scroll.place, area) {
        (Some(Place::Point(at)), _) => *at,
        (Some(Place::Node { at, .. }), Some(area)) => spot(area, *at),
        _ => {
            let (x, y) = view.center();
            Point { x, y }
        }
    };
    if let Some(node) = found {
        let (x, y) = node.frame.center();
        if !node.clipped && view.contains((x, y)) {
            return Ok(Look::Shown);
        }
        let (middle_x, middle_y) = view.center();
        return Ok(Look::Toward {
            at,
            by: Point { x: x - middle_x, y: y - middle_y },
            seen: (node.frame.x, node.frame.y),
        });
    }
    let stride = if scroll.dx != 0. || scroll.dy != 0. {
        Point { x: scroll.dx, y: scroll.dy }
    } else {
        Point { x: 0., y: (view.height * 0.8).max(40.) }
    };
    let sign = if back { -1. } else { 1. };
    let seen = tree.all().iter().map(|node| (node.frame.x, node.frame.y)).collect();
    Ok(Look::Search { at, by: Point { x: stride.x * sign, y: stride.y * sign }, seen })
}

/// Drops files from the steps file's folder onto a place, the way the
/// Finder does: GPUI drags them in as `ExternalPaths` and drops them where
/// the pointer is.
pub(crate) async fn drop_files(
    handle: AnyWindowHandle,
    drop: &FileDrop,
    folder: &Path,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let paths = drop
        .paths
        .iter()
        .map(|path| {
            let path = folder.join(path);
            if path.exists() { Ok(path) } else { Err(format!("there's no file at {}", path.display())) }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let at = aim(handle, &drop.place, cx).await?;
    #[cfg(target_os = "macos")]
    if crate::native::at(handle, at.x, at.y, cx)?.is_some() {
        return Err(format!("files drop on GPUI's view only, and a native view is at {},{}", at.x, at.y));
    }
    let position = point(px(at.x), px(at.y));
    let paths = ExternalPaths(paths.into_iter().collect());
    dispatch(handle, PlatformInput::FileDrop(FileDropEvent::Entered { position, paths }), cx)?;
    frame(handle, cx).await;
    dispatch(handle, PlatformInput::FileDrop(FileDropEvent::Pending { position }), cx)?;
    frame(handle, cx).await;
    // `FileDropEvent::Submit` is this mouse-up, but it also makes the app
    // the active one, which a hidden window must never be.
    let up = MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1 };
    dispatch(handle, PlatformInput::MouseUp(up), cx)?;
    dispatch(handle, PlatformInput::FileDrop(FileDropEvent::Exited), cx)
}

/// Presses a node, as VoiceOver does: GPUI runs its click handler. One that
/// turns the press down is found again and pressed once more.
#[cfg(target_os = "macos")]
pub(crate) async fn press(handle: AnyWindowHandle, target: &Target, cx: &mut AsyncApp) -> Result<(), String> {
    let mut tries = 0;
    loop {
        tries += 1;
        let turned_down = crate::drive::with_accessibility(handle, cx, |accessibility| {
            let node = accessibility.tree.find_shown(target)?;
            if !node.can("press") {
                return Err(format!("{} can't take press; a click on it may work", node.describe()));
            }
            Ok((!accessibility.press(node)).then(|| node.describe()))
        })
        .await?;
        match turned_down {
            None => return Ok(()),
            Some(node) if tries == 2 => return Err(format!("{node} didn't take the press")),
            Some(_) => frame(handle, cx).await,
        }
    }
}

/// Moves the keyboard focus to a node.
#[cfg(target_os = "macos")]
pub(crate) async fn focus(handle: AnyWindowHandle, target: &Target, cx: &mut AsyncApp) -> Result<(), String> {
    crate::drive::with_accessibility(handle, cx, |accessibility| {
        let node = accessibility.tree.find(target)?;
        if !node.can("focus") {
            return Err(format!("{} can't take focus", node.describe()));
        }
        accessibility.focus(node);
        Ok(())
    })
    .await
}

/// Gives a node a value: through accessibility when it takes one (tried
/// twice), else, for text, by focusing it and typing over what's there.
/// Either way the node must show the value after.
#[cfg(target_os = "macos")]
pub(crate) async fn set_value(
    handle: AnyWindowHandle,
    target: &Target,
    value: &NodeValue,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    for _ in 0..2 {
        let set = crate::drive::with_accessibility(handle, cx, |accessibility| {
            let node = accessibility.tree.find(target)?;
            let can = node.can("set_value");
            if can {
                accessibility.set_value(node, value);
            }
            Ok(can)
        })
        .await?;
        if !set {
            break;
        }
        pause(handle, SETTLE, cx).await;
        if shows(handle, target, value, cx).await?.is_ok() {
            return Ok(());
        }
    }
    let NodeValue::Text(text) = value else {
        let node = read_tree(handle, cx, |tree| Ok(tree.find(target)?.describe())).await?;
        return Err(format!("{node} didn't take the value {value}"));
    };
    let focused = crate::drive::with_accessibility(handle, cx, |accessibility| {
        let node = accessibility.tree.find(target)?;
        if node.can("focus") && !node.focused {
            accessibility.focus(node);
        }
        Ok(node.focused || node.can("focus"))
    })
    .await?;
    if !focused {
        click(handle, &Click { place: Place::node(target.clone()), ..Click::at(0., 0.) }, cx).await?;
    }
    pause(handle, SETTLE, cx).await;
    play_input(handle, &Step::Key("cmd-a".into()), cx)?;
    let typed = if text.is_empty() { Step::Key("backspace".into()) } else { Step::Type(text.clone()) };
    play_input(handle, &typed, cx)?;
    pause(handle, SETTLE, cx).await;
    shows(handle, target, value, cx).await?.map_err(|shown| format!("{shown} after typing over it"))
}

/// Whether the node shows `value`; if not, what it shows.
#[cfg(target_os = "macos")]
async fn shows(
    handle: AnyWindowHandle,
    target: &Target,
    value: &NodeValue,
    cx: &mut AsyncApp,
) -> Result<Result<(), String>, String> {
    read_tree(handle, cx, |tree| {
        let node = tree.find(target)?;
        Ok(if value.matches(node.value.as_deref()) {
            Ok(())
        } else {
            Err(format!("{} shows {:?}, not {value}", node.describe(), node.value.as_deref().unwrap_or_default()))
        })
    })
    .await
}

/// Opens a popup or dropdown (when the step names it), waits for the option
/// to show and chooses it. Each is pressed when it takes a press, else
/// clicked.
pub(crate) async fn choose(handle: AnyWindowHandle, choose: &Choose, cx: &mut AsyncApp) -> Result<(), String> {
    if let Some(node) = &choose.node {
        activate(handle, node, cx).await?;
        pause(handle, SETTLE, cx).await;
    }
    let until = Until::exists(choose.option.clone(), choose.timeout);
    wait_for_node(handle, &until, cx).await?;
    activate(handle, &choose.option, cx).await
}

async fn activate(handle: AnyWindowHandle, target: &Target, cx: &mut AsyncApp) -> Result<(), String> {
    let pressable = read_tree(handle, cx, |tree| Ok(tree.find_shown(target)?.can("press"))).await?;
    if pressable {
        press(handle, target, cx).await
    } else {
        click(handle, &Click { place: Place::node(target.clone()), ..Click::at(0., 0.) }, cx).await
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn press(_: AnyWindowHandle, _: &Target, _: &mut AsyncApp) -> Result<(), String> {
    Err(crate::drive::NO_TREE.into())
}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn focus(_: AnyWindowHandle, _: &Target, _: &mut AsyncApp) -> Result<(), String> {
    Err(crate::drive::NO_TREE.into())
}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn set_value(_: AnyWindowHandle, _: &Target, _: &NodeValue, _: &mut AsyncApp) -> Result<(), String> {
    Err(crate::drive::NO_TREE.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steps::Scroll;
    use crate::tree::Frame;

    fn node(role: &str, id: &str, frame: Frame, children: Vec<Node>) -> Node {
        Node { role: role.into(), mac_role: role.into(), id: Some(id.into()), frame, children, ..Node::default() }
    }

    /// A window 800x500 with a list at 400,100 (300x200) of 20 rows 40 tall.
    fn window() -> Tree {
        let rows = (0..20)
            .map(|row| {
                let frame = Frame { x: 400., y: 100. + 40. * row as f32, width: 300., height: 40. };
                node("ListItem", &format!("row-{}", row + 1), frame, vec![])
            })
            .collect();
        let list = node("List", "rows", Frame { x: 400., y: 100., width: 300., height: 200. }, rows);
        let mut tree = Tree {
            nodes: vec![node("Window", "window", Frame { x: 0., y: 0., width: 800., height: 500. }, vec![list])],
        };
        let mut handle = 0;
        for node in tree.nodes.iter_mut() {
            number(node, &mut handle);
        }
        tree.mark_clipped();
        tree
    }

    fn number(node: &mut Node, handle: &mut usize) {
        node.handle = *handle;
        *handle += 1;
        for child in &mut node.children {
            number(child, handle);
        }
    }

    fn until(id: &str) -> Scroll {
        Scroll { place: None, until: Some(Target::Id(id.into())), ..Scroll::at(0., 0., 0., 0.) }
    }

    #[test]
    fn a_scroll_until_stops_once_the_node_shows_in_its_list() {
        let tree = window();
        assert!(matches!(look(&tree, &until("row-2"), &Target::Id("row-2".into()), false), Ok(Look::Shown)));
    }

    #[test]
    fn a_scroll_until_goes_straight_to_a_node_below_the_list() {
        let tree = window();
        // Row 8's middle is at 400, below the list's bottom at 300 but
        // inside the window: the list hides it, not the window.
        let Ok(Look::Toward { at, by, .. }) = look(&tree, &until("row-8"), &Target::Id("row-8".into()), false) else {
            panic!("should scroll toward row 8");
        };
        assert_eq!(at, Point { x: 550., y: 200. });
        assert_eq!(by, Point { x: 0., y: 200. });
    }

    #[test]
    fn a_scroll_until_strides_while_the_node_isnt_there() {
        let mut tree = window();
        tree.nodes[0].children[0].role = "ScrollArea".into();
        let Ok(Look::Search { by, .. }) = look(&tree, &until("row-40"), &Target::Id("row-40".into()), false) else {
            panic!("should search");
        };
        assert_eq!(by, Point { x: 0., y: 160. });
        let Ok(Look::Search { by, .. }) = look(&tree, &until("row-40"), &Target::Id("row-40".into()), true) else {
            panic!("should search back");
        };
        assert_eq!(by, Point { x: 0., y: -160. });
    }

    #[test]
    fn a_scroll_until_a_missing_node_needs_to_know_where() {
        let problem = look(&window(), &until("row-40"), &Target::Id("row-40".into()), false).err().unwrap();
        assert!(problem.contains("0 scroll areas: say which to scroll over"), "{problem}");
    }
}
