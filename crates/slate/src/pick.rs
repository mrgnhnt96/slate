//! `slate pick`: the app runs shown, with an overlay that outlines the node
//! under the pointer and says the selector a test would use for it
//! ([`crate::name`]), its role, label and states. A click copies the
//! selector instead of reaching the app; an option-click reaches the app,
//! to get to another screen.
//!
//! The overlay is a window of its own, borderless, see-through and deaf to
//! the mouse, laid over the main window's content as its child, so the app's
//! own views and their tree stay as they are. It has a tree like any GPUI
//! window, which the in-app server adds to the main window's, and a frame
//! the server lays over the main window's shot, so a test of `slate pick`
//! sees what a person sees.
//!
//! Clicks reach it two ways: a person's through an AppKit monitor on the
//! main window ([`crate::mac::watch_clicks`]), and the ones Slate plays into
//! the window (`slate act`) through [`takes`], which `drive` asks before it
//! hands an event to GPUI.
//!
//! `slate record` shows the same overlay, but clicks go to the app, to be
//! recorded ([`crate::record`]), and the panel says the last line recorded.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, App, AsyncApp, Bounds, ClipboardItem, Context, FontWeight, Modifiers, MouseButton, PlatformInput,
    Render, Role, SharedString, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, div, px, rgb, rgba,
};

use crate::mac::{self, Panel};
use crate::name;
use crate::tree::Frame;

/// How often the overlay looks at the pointer.
const TICK: Duration = Duration::from_millis(40);
/// How often it reads the tree again with the pointer still, for a node that
/// moved or changed under it.
const REREAD: Duration = Duration::from_millis(300);
/// How long it says it copied the selector, while the pointer stays on that
/// node.
const COPIED_FOR: Duration = Duration::from_secs(3);
/// The panel's width, and the height it's placed by.
const PANEL_WIDTH: f32 = 360.;
const PANEL_HEIGHT: f32 = 92.;
/// The room between the node and the panel, and the panel and the edges.
const GAP: f32 = 6.;

/// The overlay window's title, as `GET /tree` lists it among the windows.
pub(crate) const OVERLAY_TITLE: &str = "slate pick";

thread_local! {
    /// The overlay's window, while it's open.
    static OVERLAY: Cell<Option<AnyWindowHandle>> = const { Cell::new(None) };
    /// Left clicks Slate played into the main window since the last look.
    static PLAYED: Cell<usize> = const { Cell::new(0) };
    /// The main window, once picking has started.
    static MAIN: Cell<Option<AnyWindowHandle>> = const { Cell::new(None) };
}

/// Whether this run picks (`SLATE_PICK=1`, from `slate pick`).
pub(crate) fn enabled() -> bool {
    std::env::var(crate::protocol::ENV_PICK).is_ok_and(|value| value == "1")
}

/// The window `slate pick` picks in, once it has started.
pub(crate) fn main() -> Option<AnyWindowHandle> {
    MAIN.with(Cell::get)
}

/// The overlay's window, while `slate pick` runs.
pub(crate) fn overlay() -> Option<AnyWindowHandle> {
    OVERLAY.with(Cell::get)
}

/// Opens the overlay over `window`, the app's main window, once it has
/// opened, and keeps it on the node under the pointer.
pub(crate) fn start(window: &Window, cx: &mut App) {
    let main = window.window_handle();
    MAIN.with(|cell| cell.set(Some(main)));
    cx.spawn(async move |cx| {
        if let Err(problem) = run(main, cx).await {
            eprintln!("slate: pick stopped: {problem}");
        }
    })
    .detach();
}

/// Whether `event`, about to go to `handle`, is a left click `slate pick`
/// takes instead of the app: Slate plays it, so it's counted here. An
/// option-click goes to the app.
pub(crate) fn takes(handle: AnyWindowHandle, event: &PlatformInput) -> bool {
    if overlay().is_none() || MAIN.with(Cell::get) != Some(handle) || crate::record::enabled() {
        return false;
    }
    let ours = |button: MouseButton, modifiers: &Modifiers| button == MouseButton::Left && !modifiers.alt;
    match event {
        PlatformInput::MouseDown(down) => ours(down.button, &down.modifiers),
        PlatformInput::MouseUp(up) if ours(up.button, &up.modifiers) => {
            PLAYED.with(|played| played.set(played.get() + 1));
            true
        }
        _ => false,
    }
}

fn take_played() -> bool {
    PLAYED.with(|played| played.replace(0)) > 0
}

/// What the overlay shows about a node.
#[derive(Clone, Debug, Default, PartialEq)]
struct Picked {
    frame: Frame,
    selector: String,
    about: String,
    states: String,
}

/// The overlay's view.
#[derive(Default)]
struct Overlay {
    picked: Option<Picked>,
    /// The selector it last copied, and when.
    copied: Option<(String, Instant)>,
    /// Under `slate record`: the last line recorded, or None before the
    /// first.
    recording: Option<Option<String>>,
}

async fn run(main: AnyWindowHandle, cx: &mut AsyncApp) -> Result<(), String> {
    // The main window is still being built when `attach` calls `start`.
    cx.background_executor().timer(Duration::from_millis(100)).await;
    let bounds = cx
        .update_window(main, |_, window, _| window.bounds())
        .map_err(|error| format!("the window is gone: {error}"))?;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin: bounds.origin, size: bounds.size })),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let overlay: WindowHandle<Overlay> = cx
        .open_window(options, |window, cx| {
            window.set_window_title(OVERLAY_TITLE);
            cx.new(|_| Overlay::default())
        })
        .map_err(|error| format!("couldn't open the overlay: {error}"))?;
    let overlay_handle: AnyWindowHandle = overlay.into();
    let panels = |cx: &mut AsyncApp| -> Option<(Panel, Panel)> {
        let main = cx.update_window(main, |_, window, _| Panel::of(window)).ok()?.ok()?;
        let over = cx.update_window(overlay_handle, |_, window, _| Panel::of(window)).ok()?.ok()?;
        Some((over, main))
    };
    let (over, main_panel) = panels(cx).ok_or("the overlay or the window has no NSWindow")?;
    mac::lay_over(over, main_panel);
    let recording = crate::record::enabled();
    if !recording {
        mac::watch_clicks(main_panel);
    }
    OVERLAY.with(|cell| cell.set(Some(overlay_handle)));
    if !recording {
        eprintln!("slate: picking: point at a control; a click copies its selector, an option-click uses the app");
    }

    let mut last: Option<(f32, f32)> = None;
    let mut read_at = Instant::now();
    loop {
        cx.background_executor().timer(TICK).await;
        let Some((over, main_panel)) = panels(cx) else {
            // The app closed its main window: take the overlay with it, so
            // an app that quits when its last window closes still does.
            OVERLAY.with(|cell| cell.set(None));
            let _ = cx.update_window(overlay_handle, |_, window, _| window.remove_window());
            return Ok(());
        };
        mac::follow(over, main_panel);
        let Ok(pointer) = cx.update_window(main, |_, window, _| {
            let at = window.mouse_position();
            (f32::from(at.x), f32::from(at.y))
        }) else {
            continue;
        };
        let clicked = !recording && (mac::take_pick_click() | take_played());
        let recorded = recording.then(crate::record::last_line);
        let line_changed = overlay.read_with(cx, |view, _| view.recording != recorded).unwrap_or(false);
        if !clicked && !line_changed && last == Some(pointer) && read_at.elapsed() < REREAD {
            continue;
        }
        last = Some(pointer);
        read_at = Instant::now();
        let picked = crate::drive::read_tree(main, cx, |tree| {
            Ok(tree.hit(pointer).map(|node| {
                let named = name::name(tree, node);
                Picked {
                    frame: node.frame,
                    about: name::about(node, &named),
                    states: name::states(node),
                    selector: named.selector,
                }
            }))
        })
        .await
        .unwrap_or_else(|problem| {
            eprintln!("slate: pick couldn't read the tree: {problem}");
            None
        });
        let copy = clicked.then(|| picked.as_ref().map(|picked| picked.selector.clone())).flatten();
        if let Some(selector) = &copy {
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(selector.clone())));
            eprintln!("slate: picked {selector}");
        }
        let _ = overlay.update(cx, |view, _, cx| {
            let copied = match copy {
                Some(selector) => Some((selector, Instant::now())),
                None => view.copied.take().filter(|(selector, at)| {
                    at.elapsed() < COPIED_FOR && picked.as_ref().is_some_and(|picked| &picked.selector == selector)
                }),
            };
            if view.picked != picked || view.copied != copied || view.recording != recorded {
                view.picked = picked;
                view.copied = copied;
                view.recording = recorded;
                cx.notify();
            }
        });
    }
}

/// Where the panel goes in a window `size` big: under the node, or over it
/// when there's no room under, kept inside the window.
fn panel_at(frame: &Frame, size: (f32, f32)) -> (f32, f32) {
    let (width, height) = size;
    let x = frame.x.clamp(GAP, (width - PANEL_WIDTH - GAP).max(GAP));
    let under = frame.y + frame.height + GAP;
    let over = frame.y - GAP - PANEL_HEIGHT;
    let y = if under + PANEL_HEIGHT <= height - GAP {
        under
    } else if over >= GAP {
        over
    } else {
        (height - PANEL_HEIGHT - GAP).max(GAP)
    };
    (x, y)
}

/// A line of the panel, in the tree by `id` with its text as its label.
fn line(id: &'static str, text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    div().id(id).role(Role::Label).aria_label(text.clone()).accessibility_id(id).child(text)
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let size = (f32::from(viewport.width), f32::from(viewport.height));
        let root = div().id("slate-pick-overlay").size_full().relative();
        let Some(picked) = &self.picked else {
            return root;
        };
        let frame = picked.frame;
        let (x, y) = panel_at(&frame, size);
        let hint = match (&self.recording, &self.copied) {
            (Some(Some(line)), _) => format!("Recorded {line}"),
            (Some(None), _) => "Recording \u{b7} \u{2325}-click adds a check".to_owned(),
            (None, Some((selector, _))) => format!("Copied {selector}"),
            (None, None) => "Click copies the selector \u{b7} \u{2325}-click uses the app".to_owned(),
        };
        let outline = div()
            .id("slate-pick-outline")
            .role(Role::Group)
            .aria_label(SharedString::from(picked.selector.clone()))
            .accessibility_id("slate-pick-outline")
            .absolute()
            .left(px(frame.x - 2.))
            .top(px(frame.y - 2.))
            .w(px(frame.width + 4.))
            .h(px(frame.height + 4.))
            .border_2()
            .border_color(rgb(0xff_2d_55))
            .bg(rgba(0xff_2d_55_18));
        let panel = div()
            .id("slate-pick")
            .role(Role::Group)
            .aria_label("slate pick")
            .accessibility_id("slate-pick")
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(PANEL_WIDTH))
            .p(px(8.))
            .rounded(px(6.))
            .bg(rgb(0x1c_1f_24))
            .border_1()
            .border_color(rgb(0xff_2d_55))
            .text_color(rgb(0xf2_f2_f2))
            .text_size(px(12.))
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .font_family("Menlo")
                    .font_weight(FontWeight::BOLD)
                    .child(line("slate-pick-selector", picked.selector.clone())),
            )
            .child(line("slate-pick-about", picked.about.clone()))
            .child(div().text_color(rgb(0xb8_bd_c4)).child(line("slate-pick-states", picked.states.clone())))
            .child(div().text_color(rgb(0xff_8f_a8)).child(line("slate-pick-hint", hint)));
        root.child(outline).child(panel)
    }
}

/// The overlay's tree, for the server to add to the main window's.
pub(crate) async fn overlay_nodes(cx: &mut AsyncApp) -> Vec<crate::tree::Node> {
    let Some(overlay) = overlay() else {
        return Vec::new();
    };
    crate::drive::read_tree(overlay, cx, |tree| Ok(tree.nodes.clone())).await.unwrap_or_default()
}

/// The overlay's last frame, for a shot of the main window to show it.
#[cfg(feature = "render")]
pub(crate) fn overlay_image(cx: &mut AsyncApp) -> Option<image::RgbaImage> {
    let overlay = overlay()?;
    cx.update_window(overlay, |_, window, _| window.render_to_image().ok()).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(x: f32, y: f32, width: f32, height: f32) -> Frame {
        Frame { x, y, width, height }
    }

    #[test]
    fn the_panel_goes_under_the_node_and_over_it_near_the_bottom() {
        assert_eq!(panel_at(&frame(40., 100., 80., 24.), (720., 480.)), (40., 130.));
        assert_eq!(panel_at(&frame(40., 420., 80., 24.), (720., 480.)), (40., 420. - GAP - PANEL_HEIGHT));
        // Kept inside the right edge.
        assert_eq!(panel_at(&frame(600., 100., 80., 24.), (720., 480.)).0, 720. - PANEL_WIDTH - GAP);
        // A node as tall as the window: the panel sits at the bottom.
        assert_eq!(panel_at(&frame(0., 0., 720., 480.), (720., 480.)), (GAP, 480. - PANEL_HEIGHT - GAP));
    }
}
