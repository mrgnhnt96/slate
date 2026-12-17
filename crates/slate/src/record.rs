//! `slate record`, the app's side: the app runs shown, with `slate pick`'s
//! overlay naming the node under the pointer, and what's done in its main
//! window becomes `.slate` lines ([`crate::recorder`]) in the file
//! `SLATE_RECORD` names, rewritten as each line changes.
//!
//! Events reach it three ways: a person's mouse through an AppKit monitor
//! on the main window ([`crate::mac::watch_mouse`]), the ones Slate plays
//! into the window (`slate act`) through [`takes`], which `drive` asks before
//! it hands an event to GPUI, and keys from both through GPUI's keystroke
//! interceptor. The tree is read as each press, release and scroll comes,
//! before the app sees it, so a line names what was under the pointer then.
//! An option-click adds a check on the node and never reaches the app.

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, ScrollDelta, ScrollWheelEvent, TouchPhase, Window, point, px,
};

use crate::mac::{self, Panel};
use crate::recorder::{self, Delta, Recorder, Spot};
use crate::steps::Button;
use crate::tree::Tree;

thread_local! {
    static RECORDING: RefCell<Option<Recording>> = const { RefCell::new(None) };
}

struct Recording {
    main: AnyWindowHandle,
    file: PathBuf,
    recorder: Recorder,
    /// An option-click is down: its release is kept from the app too.
    checking: bool,
    /// The lines in the file now, and how many of them were said done.
    written: Vec<String>,
    said: usize,
}

/// The file this run records into (`SLATE_RECORD`, from `slate record`).
pub(crate) fn file() -> Option<PathBuf> {
    std::env::var_os(crate::protocol::ENV_RECORD).filter(|path| !path.is_empty()).map(PathBuf::from)
}

/// Whether this run records.
pub(crate) fn enabled() -> bool {
    file().is_some()
}

/// The last line recorded, for the overlay to show.
pub(crate) fn last_line() -> Option<String> {
    RECORDING.with_borrow(|recording| recording.as_ref().and_then(|recording| recording.written.last().cloned()))
}

/// Starts recording what's done in `window`, the app's main window.
pub(crate) fn start(window: &Window, cx: &mut App) {
    let Some(file) = file() else {
        return;
    };
    let main = window.window_handle();
    let recording =
        Recording { main, file, recorder: Recorder::default(), checking: false, written: Vec::new(), said: 0 };
    if let Err(problem) = recording.write(&[]) {
        eprintln!("slate: can't record: {problem}");
        return;
    }
    RECORDING.with_borrow_mut(|cell| *cell = Some(recording));
    cx.intercept_keystrokes(move |event, window, _| {
        if window.window_handle() == main {
            key(window, &event.keystroke);
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        // The main window is still being built when `attach` calls `start`.
        cx.background_executor().timer(Duration::from_millis(100)).await;
        if let Err(problem) = crate::drive::wake(main, cx).await {
            eprintln!("slate: recording can't read the tree: {problem}");
        }
        let Ok(Ok(panel)) = cx.update_window(main, |_, window, _| Panel::of(window)) else {
            eprintln!("slate: recording can't watch the window's mouse: it has no NSWindow");
            return;
        };
        let app = cx.clone();
        mac::watch_mouse(panel, move |seen| person(&app, main, seen));
        eprintln!("slate: recording: use the app; an option-click adds a check on the node");
    })
    .detach();
}

/// A person's mouse event AppKit is about to hand the main window: recorded,
/// and whether to keep it from the app.
fn person(app: &AsyncApp, main: AnyWindowHandle, seen: &mac::Seen) -> bool {
    // The app is borrowed when GPUI itself is busy: the event is left alone.
    app.clone()
        .update_window(main, |_, window, _| {
            let height = f32::from(window.viewport_size().height);
            input(seen, height).is_some_and(|event| takes(window, &event))
        })
        .unwrap_or(false)
}

/// The event GPUI makes of a mouse event AppKit sends (as GPUI's own
/// `platform_input_from_native` does), in points from the content's top
/// left.
fn input(seen: &mac::Seen, height: f32) -> Option<PlatformInput> {
    let position = point(px(seen.x as f32), px(height - seen.y as f32));
    let button = match seen.button {
        0 => MouseButton::Left,
        1 => MouseButton::Right,
        2 => MouseButton::Middle,
        _ => return None,
    };
    let modifiers = Modifiers {
        control: seen.flags & crate::menus::CONTROL != 0,
        alt: seen.flags & crate::menus::OPTION != 0,
        shift: seen.flags & crate::menus::SHIFT != 0,
        platform: seen.flags & crate::menus::COMMAND != 0,
        function: seen.flags & (1 << 23) != 0,
    };
    let click_count = seen.clicks.max(1);
    Some(match seen.kind {
        mac::SeenKind::Down => {
            PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count, first_mouse: false })
        }
        mac::SeenKind::Up => PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count }),
        mac::SeenKind::Dragged => {
            PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(button), modifiers })
        }
        mac::SeenKind::Scroll { dx, dy, precise } => {
            let raw = point(dx as f32, dy as f32);
            PlatformInput::ScrollWheel(ScrollWheelEvent {
                position,
                delta: if precise { ScrollDelta::Pixels(raw.map(px)) } else { ScrollDelta::Lines(raw) },
                modifiers,
                touch_phase: TouchPhase::Moved,
            })
        }
    })
}

/// Records `event`, about to go to `window`, when it's the main window of a
/// recording, and says whether to keep it from the app: an option-click,
/// which adds a check instead.
pub(crate) fn takes(window: &Window, event: &PlatformInput) -> bool {
    RECORDING.with_borrow_mut(|recording| {
        let Some(recording) = recording.as_mut().filter(|recording| recording.main == window.window_handle()) else {
            return false;
        };
        let kept = recording.take(window, event);
        recording.save();
        kept
    })
}

impl Recording {
    fn take(&mut self, window: &Window, event: &PlatformInput) -> bool {
        let at = |position: gpui_kit::Point<gpui_kit::Pixels>| (f32::from(position.x), f32::from(position.y));
        match event {
            PlatformInput::MouseDown(down) if down.button == MouseButton::Left && down.modifiers.alt => {
                self.checking = true;
                if let Some(tree) = tree(window)
                    && let Some(node) = tree.hit(at(down.position))
                {
                    let selector = crate::name::name(&tree, node).selector;
                    self.recorder.check(&selector, recorder::check(&tree, node));
                }
                true
            }
            PlatformInput::MouseUp(up) if self.checking && up.button == MouseButton::Left => {
                self.checking = false;
                true
            }
            PlatformInput::MouseDown(down) => {
                if let Some(button) = button(down.button) {
                    let modifiers = crate::steps::Modifiers {
                        control: down.modifiers.control,
                        alt: down.modifiers.alt,
                        shift: down.modifiers.shift,
                        platform: down.modifiers.platform,
                        function: down.modifiers.function,
                    };
                    self.recorder.down(spot(window, at(down.position)), button, down.click_count, modifiers);
                }
                false
            }
            PlatformInput::MouseUp(up) => {
                if button(up.button).is_some() {
                    self.recorder.up(spot(window, at(up.position)));
                }
                false
            }
            PlatformInput::MouseMove(moved) if moved.pressed_button.is_some() => {
                self.recorder.dragged(at(moved.position));
                false
            }
            PlatformInput::ScrollWheel(wheel) => {
                let delta = match wheel.delta {
                    ScrollDelta::Pixels(by) => Delta::from_wheel(false, f32::from(by.x), f32::from(by.y)),
                    ScrollDelta::Lines(by) => Delta::from_wheel(true, by.x, by.y),
                };
                let at = at(wheel.position);
                if !self.recorder.scroll_more(at, delta) {
                    let spot = match tree(window) {
                        Some(tree) => Spot::of_scroll(&tree, at),
                        None => Spot { at, node: None },
                    };
                    self.recorder.scroll(spot, delta);
                }
                false
            }
            _ => false,
        }
    }

    /// Writes the lines when they changed, and says each line once it's done.
    fn save(&mut self) {
        let lines = self.recorder.lines();
        for line in self.recorder.done().iter().skip(self.said) {
            eprintln!("slate: recorded {line}");
        }
        self.said = self.recorder.done().len();
        if lines == self.written {
            return;
        }
        match self.write(&lines) {
            Ok(()) => self.written = lines,
            Err(problem) => eprintln!("slate: can't write the recording: {problem}"),
        }
    }

    /// Writes the file whole, through a file beside it, so the `slate`
    /// command never reads half of it.
    fn write(&self, lines: &[String]) -> Result<(), String> {
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let next = self.file.with_extension("next");
        std::fs::write(&next, text).map_err(|error| format!("writing {}: {error}", next.display()))?;
        std::fs::rename(&next, &self.file).map_err(|error| format!("writing {}: {error}", self.file.display()))
    }
}

fn button(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Right => Some(Button::Right),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Navigate(_) => None,
    }
}

/// The window's tree now, without its web views' pages; None, said once a
/// read, when it can't be read.
fn tree(window: &Window) -> Option<Tree> {
    crate::drive::accessibility(window, &[])
        .map(|accessibility| accessibility.tree)
        .inspect_err(|problem| eprintln!("slate: recording can't read the tree: {problem}"))
        .ok()
}

/// Whether a text field has the keyboard: GPUI's focus, from its own
/// record of the tree, since macOS says a node is focused only while its
/// window is the key window, or macOS's.
fn text_has_keyboard(window: &Window) -> bool {
    let Some(tree) = tree(window) else {
        return false;
    };
    let focused = window.debug_a11y_tree_json().and_then(|record| gpui_focus(&record));
    tree.all()
        .into_iter()
        .any(|node| (node.focused || node.node_ref.is_some_and(|id| Some(id) == focused)) && recorder::takes_text(node))
}

/// The AccessKit id (a node's `ref`) of the node GPUI's focus is on, from
/// its record of the tree.
fn gpui_focus(record: &str) -> Option<u64> {
    let record: serde_json::Value = serde_json::from_str(record).ok()?;
    let key = record["gpui_focus"].as_str()?;
    record["nodes"][key]["accesskit_id"].as_str()?.parse().ok()
}

fn spot(window: &Window, at: (f32, f32)) -> Spot {
    match tree(window) {
        Some(tree) => Spot::of(&tree, at),
        None => Spot { at, node: None },
    }
}

/// A key pressed in the main window, played or a person's. A character goes
/// into a run of typing while a text field has the keyboard; any other key
/// is pressed.
fn key(window: &Window, keystroke: &Keystroke) {
    if recorder::is_modifier_key(&keystroke.key) {
        return;
    }
    let key = keystroke.unparse();
    // Quitting ends the recording; it isn't a step of it.
    if key == "cmd-q" {
        return;
    }
    let modifiers = keystroke.modifiers;
    let character = keystroke
        .key_char
        .as_deref()
        .filter(|_| !modifiers.platform && !modifiers.control && !modifiers.function)
        .and_then(|text| {
            let mut characters = text.chars();
            characters.next().filter(|character| !character.is_control() && characters.next().is_none())
        });
    RECORDING.with_borrow_mut(|recording| {
        let Some(recording) = recording.as_mut() else {
            return;
        };
        let typed = character.filter(|_| recording.recorder.typing() || text_has_keyboard(window));
        recording.recorder.key(&key, typed);
        recording.save();
    });
}
