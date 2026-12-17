//! Slate runs a GPUI app hidden, so an agent can screenshot it and drive it
//! with keys and clicks without a window ever showing on screen or taking
//! focus from the app in front.
//!
//! An app adds four calls around opening its main window. They do nothing
//! unless the app was launched with `SLATE=1` (the `slate` command does that):
//!
//! ```ignore
//! slate::application().run(|cx| {
//!     let options = slate::window_options(WindowOptions { ..Default::default() }, cx);
//!     cx.open_window(options, |window, cx| {
//!         slate::attach(window, cx);
//!         cx.new(|cx| MainWindow::new(window, cx))
//!     })
//!     .expect("open the main window");
//!     slate::activate(cx);
//! });
//! ```
//!
//! Under Slate the app is an accessory app (no Dock icon, never frontmost),
//! the window opens without focus at the size the command asked for, and it
//! sits one level below the desktop picture with clicks passing through it.
//! There it keeps drawing and can be captured, but is never seen. Every other
//! window the app opens (popouts, panels, second windows) is hidden the same
//! way without a call, and none ever becomes key to macOS.
//!
//! The capture: with the `render` feature the app renders its own window
//! with Metal (`Window::render_to_image`), which needs no Screen Recording
//! permission. That draws only GPUI's scene, so Slate asks WebKit for a
//! picture of each web view the app lays over it (a `wry` WKWebView, with
//! `takeSnapshotWithConfiguration:`, also in the app's own process) and lays
//! it over the frame where the view shows, transparent parts and all. Without
//! the feature, the `slate` command captures the window with
//! `screencapture -l`.
//!
//! Driving: with `SLATE_STEPS` the app plays a steps file ([`steps`]) on the
//! hidden window itself, through GPUI's own keystroke and mouse dispatch,
//! saves each shot into `SLATE_OUT` and quits. So focus, text cursors and
//! hover behave, GPUI is told the window is key, though macOS never makes it
//! key.
//!
//! Steps can also find controls in the window's accessibility tree, the one
//! GPUI builds with AccessKit for VoiceOver, and press, focus, click or wait
//! for them by accessibility id or role and label ([`tree`]), or by a
//! selector like `row in #inbox :has(#unread-dot) first` ([`select`]).
//! An `expect` step checks a node once and an `until` step waits for it:
//! that it's enabled, focused, holds some text, has a number in a range, or
//! that a target matches so many nodes ([`check`]).
//!
//! A `wait for idle` step waits until the window has settled: nothing left
//! to draw or animate, no node marked busy, and nothing the app marked as
//! loading with [`loading()`] ([`idle`]).
//!
//! All the unsafe code (the AppKit calls) lives in this crate, so apps can
//! keep `unsafe_code = "forbid"`.

pub mod check;
pub mod clock;
pub mod idle;
pub mod keys;
pub mod loading;
pub mod look;
pub mod menus;
pub mod name;
pub mod pixels;
pub mod protocol;
pub mod recorder;
pub mod registry;
pub mod select;
pub mod steps;
pub mod test_lang;
pub mod tree;
pub mod wire;

pub use loading::{Loading, loading};

/// Every setting of its time and look this launch was given
/// (`docs/time-and-look.md`), each `None` when it wasn't. Every one is
/// `None` when slate didn't launch the app (under `SLATE=1` or with a launch
/// token).
pub fn look() -> &'static look::Look {
    static LOOK: std::sync::OnceLock<look::Look> = std::sync::OnceLock::new();
    LOOK.get_or_init(look::Look::from_env)
}
pub use protocol::{Config, Shot, Size};

#[cfg(all(feature = "gpui", target_os = "macos"))]
mod mac;

#[cfg(feature = "gpui")]
mod app;

#[cfg(feature = "gpui")]
mod apply;

#[cfg(feature = "gpui")]
mod act;

#[cfg(feature = "gpui")]
mod drive;

#[cfg(all(feature = "gpui", target_os = "macos"))]
mod native;

#[cfg(all(feature = "gpui", target_os = "macos"))]
mod page;

#[cfg(all(feature = "gpui", target_os = "macos"))]
mod pick;

#[cfg(all(feature = "gpui", target_os = "macos"))]
mod record;

#[cfg(feature = "gpui")]
mod render;

#[cfg(feature = "gpui")]
mod server;

#[cfg(all(feature = "render", target_os = "macos"))]
mod snapshot;

#[cfg(all(feature = "gpui", target_os = "macos"))]
mod windows;

#[cfg(feature = "gpui")]
pub use app::{activate, application, attach, config, enabled, hidden, window_options};
