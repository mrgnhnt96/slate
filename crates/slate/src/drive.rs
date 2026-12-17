//! Plays a steps file on the hidden window (`SLATE_STEPS`), saves a PNG for
//! each shot into `SLATE_OUT`, writes the drive's record and quits.
//!
//! A window below the desktop gets no key presses or clicks from macOS, so the
//! app plays them itself: keys through `Window::dispatch_keystroke`, which
//! runs the keymap in the focused element's key contexts and then types into
//! the focused text field, and the mouse through `Window::dispatch_event`.
//! Clicks, drags and keys meant for a native view the app laid over GPUI's
//! (a web view) go to that view as AppKit events instead (`native`). The
//! steps that act on a place or a node are played by `act`.

use std::path::{Path, PathBuf};

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, Window, point, px, size,
};

use std::time::{Duration, Instant};

use crate::act;
use crate::check::Check;
use crate::idle::{Draws, FRAME_GAP};
use crate::protocol::Shot;
use crate::steps::{self, Button, DRAG_FRAME, Drive, DriveShot, MoveTo, NodeValue, POLL, Place, SETTLE, Step, Until};
use crate::tree::Tree;
use crate::wire::{Busy, OpenWindow};

/// Plays the steps once the app has had `wait` to load, then quits the app.
pub(crate) fn start(handle: AnyWindowHandle, steps_file: PathBuf, out: PathBuf, cx: &mut App) {
    let wait = crate::config().wait;
    cx.spawn(async move |cx| {
        // Frames while the app loads, so a view it builds while rendering
        // gets to load before the first step.
        crate::app::draw_for(handle, wait, cx).await;
        let drive = play(handle, &steps_file, &out, cx).await;
        if let Some(problem) = &drive.error {
            eprintln!("slate: {problem}");
        }
        if let Err(error) = drive.write(&out) {
            eprintln!("slate: writing the drive into {}: {error}", out.display());
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

async fn play(handle: AnyWindowHandle, steps_file: &Path, out: &Path, cx: &mut AsyncApp) -> Drive {
    let mut drive = Drive { look: crate::apply::report(), ..Drive::default() };
    let steps = match steps::read(steps_file) {
        Ok(steps) => steps,
        Err(problem) => {
            drive.error = Some(problem);
            return drive;
        }
    };
    if let Err(error) = std::fs::create_dir_all(out) {
        drive.error = Some(format!("making {}: {error}", out.display()));
        return drive;
    }
    // Files to drop are named from the steps file's folder.
    let folder = steps_file.parent().unwrap_or(Path::new("."));
    // Draw first, so the first click lands on what the window shows now.
    crate::app::present(handle, cx);
    for (index, step) in steps.iter().enumerate() {
        let played = match step {
            Step::Wait(ms) => {
                cx.background_executor().timer(std::time::Duration::from_millis(*ms)).await;
                Ok(())
            }
            Step::Shot(name) => shoot(handle, out, name, cx).await.map(|shot| drive.shots.push(shot)),
            Step::Menus(name) => save_menus(out, name).map(|()| drive.menus.push(name.clone())),
            Step::Tree(name) => save_tree(handle, out, name, cx).await.map(|()| drive.trees.push(name.clone())),
            Step::Until(until) => wait_for_node(handle, until, cx).await,
            Step::Idle(idle) => wait_for_idle(handle, idle.timeout, cx)
                .await
                .and_then(|waited| waited.map_err(|busy| crate::idle::still_busy(&busy, idle.timeout))),
            Step::Expect(check) => expect(handle, check, cx).await,
            Step::Compare(_) => {
                Err("compare needs the app's server: drive an app built with a slate that serves, or with --to".into())
            }
            Step::Accessibility(_) => Err("check accessibility needs the app's server: drive an app built with a \
                 slate that serves, or with --to"
                .into()),
            Step::WaitForWindow(wait) => wait_for_window(handle, wait, cx).await,
            step => act(handle, step, folder, cx).await,
        };
        if let Err(problem) = played {
            drive.error = Some(format!("step {} ({}): {problem}", index + 1, step.describe()));
            break;
        }
        drive.played += 1;
        settle(handle, step, cx).await;
    }
    // A drive that ends mid-drag lets go, so the app isn't left holding it.
    if act::holding() {
        if let Err(problem) = act::release(cx) {
            eprintln!("slate: letting go of the held button: {problem}");
        }
        settle(handle, &Step::Release(steps::Release {}), cx).await;
    }
    drive
}

/// Time for the app to handle a step (focus listeners, spawned tasks, a
/// resize), then a frame, so the next click hits what changed. After a step
/// that acts that's until the window is idle, for at most
/// [`steps::SETTLE_TIMEOUT`]: then the next step plays anyway, as it does
/// after [`SETTLE`] when the window can't be read.
async fn settle(handle: AnyWindowHandle, step: &Step, cx: &mut AsyncApp) {
    // A run-out counts as settled: it waited its while.
    let waited = step.acts() && wait_for_idle(handle, steps::SETTLE_TIMEOUT, cx).await.is_ok();
    if !waited {
        cx.background_executor().timer(SETTLE).await;
    }
    crate::app::present(handle, cx);
}

/// Plays a step that does something to the app, the ones an in-app server
/// takes as `POST /act` other than `menus`. Files to drop are named from
/// `folder`.
pub(crate) async fn act(handle: AnyWindowHandle, step: &Step, folder: &Path, cx: &mut AsyncApp) -> Result<(), String> {
    if step.os() {
        return Err(format!("{} goes to a phone's OS: it needs slate drive --to a phone connection", step.describe()));
    }
    match step {
        Step::Menu(path) => choose_menu(path),
        Step::Press(target) => act::press(handle, target, cx).await,
        Step::Focus(target) => act::focus(handle, target, cx).await,
        Step::Click(_) | Step::LongPress(_) | Step::Drag(_) | Step::Drop(_) | Step::Unhover(_) if act::holding() => {
            act::not_held()
        }
        Step::Hover(place) if act::holding() => {
            act::move_to(handle, &MoveTo { moves: 1, ..MoveTo::to(place.clone()) }, cx).await
        }
        Step::Move(at) if act::holding() => {
            act::move_to(handle, &MoveTo { moves: 1, ..MoveTo::to(Place::Point(*at)) }, cx).await
        }
        Step::Click(click) => act::click(handle, click, cx).await,
        Step::Hover(place) => act::hover(handle, place, cx).await,
        Step::Unhover(target) => act::unhover(handle, target, cx).await,
        Step::LongPress(press) => act::long_press(handle, press, cx).await,
        Step::Scroll(scroll) => act::scroll(handle, scroll, cx).await,
        Step::Drag(drag) => act::drag(handle, drag, cx).await,
        Step::PressAt(press) => act::press_at(handle, press, cx).await,
        Step::MoveTo(to) => act::move_to(handle, to, cx).await,
        Step::Release(_) => act::release(cx),
        Step::Clear(target) => act::set_value(handle, target, &NodeValue::Text(String::new()), cx).await,
        Step::SetValue(set) => act::set_value(handle, &set.node, &set.value, cx).await,
        Step::Choose(choose) => act::choose(handle, choose, cx).await,
        Step::Drop(drop) => act::drop_files(handle, drop, folder, cx).await,
        Step::Key(_) | Step::Type(_) | Step::Move(_) | Step::Resize(_) => play_input(handle, step, cx),
        Step::CloseWindow(close) => close_window(handle, close.window.as_deref(), cx),
        Step::Wait(_)
        | Step::Shot(_)
        | Step::Menus(_)
        | Step::Tree(_)
        | Step::Until(_)
        | Step::Idle(_)
        | Step::Expect(_)
        | Step::Compare(_)
        | Step::Back
        | Step::Home
        | Step::TapOs(_)
        | Step::Accessibility(_)
        | Step::WaitForWindow(_) => Err(format!("{} isn't something the app does", step.describe())),
    }
}

/// The app's open windows by id, each with what `GET /tree` says of it:
/// `main` is the one a request without `window` reads.
pub(crate) fn open_windows(main: AnyWindowHandle, cx: &mut AsyncApp) -> Vec<(AnyWindowHandle, OpenWindow)> {
    let mut handles = cx.update(|cx| cx.windows());
    handles.sort_by_key(|handle| handle.window_id().as_u64());
    handles
        .into_iter()
        .filter_map(|handle| {
            cx.update_window(handle, |_, window, _| {
                let viewport = window.viewport_size();
                let open = OpenWindow {
                    id: handle.window_id().as_u64(),
                    title: window.window_title(),
                    main: handle == main,
                    width: f32::from(viewport.width),
                    height: f32::from(viewport.height),
                };
                (handle, open)
            })
            .ok()
        })
        .collect()
}

/// The open window `name` names: the one with that id, else the one with
/// that title. None when no window is it; an error when more than one has
/// the title.
pub(crate) fn find_window(
    main: AnyWindowHandle,
    name: &str,
    cx: &mut AsyncApp,
) -> Result<Option<AnyWindowHandle>, String> {
    let windows = open_windows(main, cx);
    if let Ok(id) = name.trim().parse::<u64>()
        && let Some((handle, _)) = windows.iter().find(|(_, open)| open.id == id)
    {
        return Ok(Some(*handle));
    }
    let titled: Vec<_> = windows.iter().filter(|(_, open)| open.title == name).collect();
    match titled.as_slice() {
        [] => Ok(None),
        [(handle, _)] => Ok(Some(*handle)),
        many => {
            let ids: Vec<String> = many.iter().map(|(_, open)| open.id.to_string()).collect();
            Err(format!("{} windows are {name:?} (ids {}); name one by its id", many.len(), ids.join(", ")))
        }
    }
}

/// What a message says of the windows that are open: `"Inbox" (1, main),
/// "Accounts" (2)`.
pub(crate) fn describe_windows(main: AnyWindowHandle, cx: &mut AsyncApp) -> String {
    let windows = open_windows(main, cx);
    if windows.is_empty() {
        return "no window is open".into();
    }
    let said: Vec<String> = windows
        .iter()
        .map(|(_, open)| {
            let main = if open.main { ", main" } else { "" };
            format!("{:?} ({}{main})", open.title, open.id)
        })
        .collect();
    format!("the open windows are {}", said.join(", "))
}

/// Closes the window `name` names, or `handle` without one, the way its
/// close button does.
pub(crate) fn close_window(handle: AnyWindowHandle, name: Option<&str>, cx: &mut AsyncApp) -> Result<(), String> {
    let window = match name {
        Some(name) => find_window(handle, name, cx)?
            .ok_or_else(|| format!("no window is {name:?}: {}", describe_windows(handle, cx)))?,
        None => handle,
    };
    cx.update_window(window, |_, window, _| window.remove_window())
        .map_err(|error| format!("the window is gone: {error}"))
}

/// Waits until the window `wait` names is open, or with `gone` closed,
/// looking every [`POLL`].
pub(crate) async fn wait_for_window(
    main: AnyWindowHandle,
    wait: &steps::WaitWindow,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let start = Instant::now();
    loop {
        // Two windows of that title are open: it isn't gone.
        let open = find_window(main, &wait.window, cx).map_or(true, |found| found.is_some());
        if open != wait.gone {
            return Ok(());
        }
        if start.elapsed() >= Duration::from_millis(wait.timeout) {
            let state = if wait.gone { "still open" } else { "not open" };
            return Err(format!(
                "window {:?} is {state} after {} ms: {}",
                wait.window,
                wait.timeout,
                describe_windows(main, cx)
            ));
        }
        cx.background_executor().timer(POLL).await;
    }
}

pub(crate) fn play_input(handle: AnyWindowHandle, step: &Step, cx: &mut AsyncApp) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if crate::native::play(handle, step, cx)? {
        return Ok(());
    }
    cx.update_window(handle, |_, window, cx| input(window, cx, step))
        .unwrap_or_else(|error| Err(format!("the window is gone: {error}")))
}

/// A short pause, then a frame, between the moves of a drag.
pub(crate) async fn frame(handle: AnyWindowHandle, cx: &mut AsyncApp) {
    cx.background_executor().timer(DRAG_FRAME).await;
    crate::app::present(handle, cx);
}

pub(crate) fn dispatch(handle: AnyWindowHandle, event: PlatformInput, cx: &mut AsyncApp) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if crate::pick::takes(handle, &event) {
        return Ok(());
    }
    cx.update_window(handle, |_, window, cx| {
        // Under `slate record` it's recorded first, and an option-click,
        // which adds a check, never reaches the app.
        #[cfg(target_os = "macos")]
        if crate::record::takes(window, &event) {
            return;
        }
        window.dispatch_event(event, cx);
    })
    .map_err(|error| format!("the window is gone: {error}"))
}

/// Saves the window's accessibility tree as `<name>.json`.
async fn save_tree(handle: AnyWindowHandle, out: &Path, name: &str, cx: &mut AsyncApp) -> Result<(), String> {
    let tree = read_tree(handle, cx, |tree| Ok(tree.clone())).await?;
    let path = out.join(format!("{name}.json"));
    tree.write(&path).map_err(|error| format!("writing {}: {error}", path.display()))
}

/// Waits until what `until` waits for holds: a frame drawn, then a look at
/// the tree, every [`POLL`]. When it runs out, says what it saw last.
pub(crate) async fn wait_for_node(handle: AnyWindowHandle, until: &Until, cx: &mut AsyncApp) -> Result<(), String> {
    let start = Instant::now();
    let timeout = Duration::from_millis(until.timeout);
    loop {
        crate::app::present(handle, cx);
        let Err(miss) = read_tree(handle, cx, |tree| Ok(until.evaluate(tree))).await? else {
            return Ok(());
        };
        let waited = start.elapsed();
        if waited >= timeout {
            return Err(miss.after(until.timeout));
        }
        cx.background_executor().timer(POLL.min(timeout - waited)).await;
    }
}

/// Waits until the window is idle ([`crate::idle`]), looking again every
/// [`SETTLE`]. Gives what was still busy at the last look when it runs out
/// after `timeout` milliseconds; the outer error is a look that failed.
pub(crate) async fn wait_for_idle(
    handle: AnyWindowHandle,
    timeout: u64,
    cx: &mut AsyncApp,
) -> Result<Result<(), Vec<Busy>>, String> {
    let start = Instant::now();
    let timeout = Duration::from_millis(timeout);
    loop {
        let busy = busy(handle, cx).await?;
        if busy.is_empty() {
            return Ok(Ok(()));
        }
        let waited = start.elapsed();
        if waited >= timeout {
            return Ok(Err(busy));
        }
        cx.background_executor().timer(SETTLE.min(timeout - waited)).await;
    }
}

/// What keeps the window from being idle now, empty when it is: it's asked
/// for two frames [`FRAME_GAP`] apart and the ones it draws are counted, then
/// its tree is read for busy nodes.
pub(crate) async fn busy(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<Vec<Busy>, String> {
    let draws = draws(handle, cx).await?;
    let tree = read_tree(handle, cx, |tree| Ok(tree.clone())).await?;
    Ok(crate::idle::reasons(draws, &tree, &crate::loading::now()))
}

#[cfg(target_os = "macos")]
async fn draws(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<Draws, String> {
    // GPUI numbers its frames in the accessibility record, kept only while
    // something reads the tree.
    wake(handle, cx).await?;
    let frame = |cx: &mut AsyncApp| {
        cx.update_window(handle, |_, window, _| window.debug_a11y_tree_json())
            .map_err(|error| format!("the window is gone: {error}"))?
            .as_deref()
            .and_then(crate::idle::frame_number)
            .ok_or_else(|| "GPUI hasn't numbered a frame of the window yet".to_string())
    };
    let before = frame(cx)?;
    crate::app::offer_frame(handle, cx);
    let first = frame(cx)?;
    cx.background_executor().timer(FRAME_GAP).await;
    crate::app::offer_frame(handle, cx);
    let after = frame(cx)?;
    Ok(Draws { first: first.saturating_sub(before), after: after.saturating_sub(first) })
}

#[cfg(not(target_os = "macos"))]
async fn draws(_: AnyWindowHandle, _: &mut AsyncApp) -> Result<Draws, String> {
    Err(NO_TREE.into())
}

/// Checks a node once, on a frame drawn now.
async fn expect(handle: AnyWindowHandle, check: &Check, cx: &mut AsyncApp) -> Result<(), String> {
    crate::app::present(handle, cx);
    read_tree(handle, cx, |tree| Ok(check.evaluate(tree))).await?.map_err(|miss| miss.to_string())
}

/// Reads the window's accessibility tree, with GPUI's views and source lines
/// added, and answers from it.
#[cfg(target_os = "macos")]
pub(crate) async fn read_tree<T>(
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
    answer: impl FnOnce(&Tree) -> Result<T, String>,
) -> Result<T, String> {
    with_accessibility(handle, cx, |accessibility| answer(&accessibility.tree)).await
}

/// Reads the window's accessibility tree and acts on its elements, in the
/// same turn of the run loop they're good for.
#[cfg(target_os = "macos")]
pub(crate) async fn with_accessibility<T>(
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
    answer: impl FnOnce(&crate::mac::Accessibility) -> Result<T, String>,
) -> Result<T, String> {
    wake(handle, cx).await?;
    let pages = crate::page::read(handle, cx).await?;
    cx.update_window(handle, |_, window, _| answer(&accessibility(window, &pages)?))
        .map_err(|error| format!("the window is gone: {error}"))?
}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn read_tree<T>(
    _: AnyWindowHandle,
    _: &mut AsyncApp,
    _: impl FnOnce(&Tree) -> Result<T, String>,
) -> Result<T, String> {
    Err(NO_TREE.into())
}

#[cfg(not(target_os = "macos"))]
pub(crate) const NO_TREE: &str = "Slate reads the accessibility tree on macOS only";

/// The tree as macOS reads it, with GPUI's record of it added, then the web
/// views' pages, which GPUI's record doesn't pair with.
#[cfg(target_os = "macos")]
pub(crate) fn accessibility(window: &Window, pages: &[crate::page::Page]) -> Result<crate::mac::Accessibility, String> {
    let mut accessibility = crate::mac::accessibility(window)?;
    if let Some(record) = window.debug_a11y_tree_json() {
        accessibility.tree.add_gpui_record(&record);
    }
    accessibility.add_pages(crate::mac::View::of(window)?, pages);
    accessibility.tree.mark_clipped();
    accessibility.tree.mark_covered();
    accessibility.tree.add_read_refs();
    Ok(accessibility)
}

/// GPUI builds the tree only once something asks for it, so the first time,
/// ask, then give the app a frame to build it in.
#[cfg(target_os = "macos")]
pub(crate) async fn wake(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<(), String> {
    let woke = cx
        .update_window(handle, |_, window, _| crate::mac::wake_accessibility(window))
        .map_err(|error| format!("the window is gone: {error}"))??;
    if woke {
        crate::app::present(handle, cx);
        cx.background_executor().timer(SETTLE).await;
        crate::app::present(handle, cx);
    }
    Ok(())
}

/// Saves the menu bar as `<name>.json`.
pub(crate) fn save_menus(out: &Path, name: &str) -> Result<(), String> {
    let bar = menu_bar()?;
    let path = out.join(format!("{name}.json"));
    let text = serde_json::to_string_pretty(&bar).map_err(|error| error.to_string())?;
    std::fs::write(&path, text + "\n").map_err(|error| format!("writing {}: {error}", path.display()))
}

#[cfg(target_os = "macos")]
fn min_size(window: &Window) -> Result<crate::Size, String> {
    crate::mac::min_size(window)
}

#[cfg(not(target_os = "macos"))]
fn min_size(_: &Window) -> Result<crate::Size, String> {
    Ok(crate::Size { width: 0., height: 0. })
}

#[cfg(target_os = "macos")]
pub(crate) fn menu_bar() -> Result<Vec<crate::menus::MenuItem>, String> {
    crate::mac::menu_bar()
}

#[cfg(target_os = "macos")]
fn choose_menu(path: &str) -> Result<(), String> {
    crate::mac::choose_menu(&steps::menu_path(path)?)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn menu_bar() -> Result<Vec<crate::menus::MenuItem>, String> {
    Err("Slate reads the menu bar on macOS only".into())
}

#[cfg(not(target_os = "macos"))]
fn choose_menu(_: &str) -> Result<(), String> {
    Err("Slate chooses from the menu bar on macOS only".into())
}

/// How long the window server takes to show a presented frame, which
/// `screencapture` reads. Without it, the shot shows the step before.
const COMPOSITE: std::time::Duration = std::time::Duration::from_millis(150);

/// Saves the window as `<name>.png`, rendered by the app when it can, else
/// with `screencapture -l` (which needs Screen Recording permission).
async fn shoot(handle: AnyWindowHandle, out: &Path, name: &str, cx: &mut AsyncApp) -> Result<DriveShot, String> {
    let shot = capture(handle, &out.join(format!("{name}.png")), cx).await?;
    // The drive says the look once, not each shot.
    Ok(DriveShot { name: name.to_string(), shot: Shot { look: None, ..shot } })
}

/// Saves the window to `path`, rendered by the app when it can, else with
/// `screencapture -l`.
pub(crate) async fn capture(handle: AnyWindowHandle, path: &Path, cx: &mut AsyncApp) -> Result<Shot, String> {
    let mut shot = crate::app::shot(handle, path, cx).await?;
    if shot.image.is_none() {
        cx.background_executor().timer(COMPOSITE).await;
        screencapture(shot.window_id, path).map_err(|problem| match &shot.render_error {
            Some(render) => format!("{problem}; the app can't render itself either: {render}"),
            None => problem,
        })?;
        shot.image = Some(path.to_path_buf());
    }
    Ok(shot)
}

fn screencapture(window_id: u32, path: &Path) -> Result<(), String> {
    let output = std::process::Command::new("screencapture")
        .args(["-x", "-o", "-l", &window_id.to_string()])
        .arg(path)
        .output()
        .map_err(|error| format!("running screencapture: {error}"))?;
    if path.exists() {
        return Ok(());
    }
    Err(format!(
        "screencapture -l {window_id} gave no image ({}). It needs Screen Recording permission for the terminal, or \
         build the app with slate's `render` feature",
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

/// Plays a key, click, move or resize step on the window.
fn input(window: &mut Window, cx: &mut App, step: &Step) -> Result<(), String> {
    match step {
        Step::Key(keys) => {
            for key in keys.split_whitespace() {
                let keystroke = Keystroke::parse(key).map_err(|error| format!("{key:?}: {error}"))?;
                window.dispatch_keystroke(keystroke, cx);
            }
        }
        Step::Type(text) => {
            for character in text.chars() {
                window.dispatch_keystroke(typed(character), cx);
            }
        }
        Step::Click(click) => {
            let at = click.point()?;
            let position = point(px(at.x), px(at.y));
            let modifiers = modifiers(click.modifiers.as_deref())?;
            let button = match click.button {
                Button::Left => MouseButton::Left,
                Button::Right => MouseButton::Right,
                Button::Middle => MouseButton::Middle,
            };
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers }),
                cx,
            );
            #[cfg(target_os = "macos")]
            let handle = window.window_handle();
            for click_count in 1..=click.count as usize {
                for event in [
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position,
                        modifiers,
                        click_count,
                        first_mouse: false,
                    }),
                    PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count }),
                ] {
                    #[cfg(target_os = "macos")]
                    if crate::pick::takes(handle, &event) || crate::record::takes(window, &event) {
                        continue;
                    }
                    window.dispatch_event(event, cx);
                }
            }
        }
        Step::Move(to) => {
            let position = point(px(to.x), px(to.y));
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
        }
        Step::Resize(to) => {
            // A person can't drag the window below the app's own minimum.
            let to = to.at_least(min_size(window)?);
            window.resize(size(px(to.width), px(to.height)));
        }
        Step::Wait(_)
        | Step::Shot(_)
        | Step::Hover(_)
        | Step::Unhover(_)
        | Step::LongPress(_)
        | Step::Scroll(_)
        | Step::Drag(_)
        | Step::PressAt(_)
        | Step::MoveTo(_)
        | Step::Release(_)
        | Step::Clear(_)
        | Step::SetValue(_)
        | Step::Choose(_)
        | Step::Drop(_)
        | Step::Menu(_)
        | Step::Menus(_)
        | Step::Tree(_)
        | Step::Compare(_)
        | Step::Press(_)
        | Step::Focus(_)
        | Step::Expect(_)
        | Step::Until(_)
        | Step::Idle(_)
        | Step::Back
        | Step::Home
        | Step::TapOs(_)
        | Step::Accessibility(_)
        | Step::WaitForWindow(_)
        | Step::CloseWindow(_) => {
            unreachable!("played by `play`")
        }
    }
    Ok(())
}

/// The keystroke that types `character`, the way the keyboard sends it.
pub(crate) fn typed(character: char) -> Keystroke {
    let (key, shift) = match character {
        ' ' => ("space".to_string(), false),
        '\n' => ("enter".to_string(), false),
        '\t' => ("tab".to_string(), false),
        c if c.is_uppercase() => (c.to_lowercase().collect(), true),
        c => (c.to_string(), false),
    };
    Keystroke { modifiers: Modifiers { shift, ..Modifiers::default() }, key, key_char: Some(character.to_string()) }
}

pub(crate) fn modifiers(text: Option<&str>) -> Result<Modifiers, String> {
    let Some(text) = text else {
        return Ok(Modifiers::default());
    };
    let read = steps::Modifiers::parse(text)?;
    Ok(Modifiers {
        control: read.control,
        alt: read.alt,
        shift: read.shift,
        platform: read.platform,
        function: read.function,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_sends_the_key_and_the_character() {
        let a = typed('a');
        assert_eq!((a.key.as_str(), a.key_char.as_deref(), a.modifiers.shift), ("a", Some("a"), false));
        let capital = typed('Q');
        assert_eq!(
            (capital.key.as_str(), capital.key_char.as_deref(), capital.modifiers.shift),
            ("q", Some("Q"), true)
        );
        assert_eq!(typed(' ').key, "space");
        assert_eq!(typed('\n').key, "enter");
        assert_eq!(typed('é').key_char.as_deref(), Some("é"));
    }

    #[test]
    fn click_modifiers_become_gpui_modifiers() {
        let read = modifiers(Some("cmd-shift")).unwrap();
        assert!(read.platform && read.shift && !read.control);
        assert_eq!(modifiers(None).unwrap(), Modifiers::default());
        assert!(modifiers(Some("hyper")).is_err());
    }
}
