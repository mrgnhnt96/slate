//! How a GPUI app takes its look (`docs/time-and-look.md`): Slate forces the
//! appearance itself, and the app's handlers apply the accent, the text size
//! and the locale, which GPUI has no system setting for.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{App, Global, Window};

use crate::look::{Key, Report};

/// Set once `slate::application()` or `slate::hidden()` built the app: it
/// takes `appearance` then, and forces it when the launch sets one.
static APPEARANCE: AtomicBool = AtomicBool::new(false);

/// What the app took, worked out as its main window attaches.
static REPORT: OnceLock<Report> = OnceLock::new();

type Handler<T> = Box<dyn FnOnce(T, &mut Window, &mut App)>;
type LocaleHandler = Box<dyn FnOnce(&str, &mut Window, &mut App)>;

/// The handlers the app registered and `attach` hasn't called yet.
#[derive(Default)]
struct Handlers {
    accent: Option<Handler<u32>>,
    text_size: Option<Handler<f32>>,
    locale: Option<LocaleHandler>,
}

impl Global for Handlers {}

/// Applies the launch's accent: `0xrrggbb`, a `u32` for `rgb()`.
///
/// Register it before `slate::attach`, which calls it once, for the main
/// window, before its first frame. Registering it says the app takes
/// `accent`: a run that sets one the app has no handler for stops.
pub fn on_accent(cx: &mut App, handler: impl FnOnce(u32, &mut Window, &mut App) + 'static) {
    cx.default_global::<Handlers>().accent = Some(Box::new(handler));
}

/// Applies the launch's text size: a scale of the default size, an `f32`.
/// Registered and called as [`on_accent`] is.
pub fn on_text_size(cx: &mut App, handler: impl FnOnce(f32, &mut Window, &mut App) + 'static) {
    cx.default_global::<Handlers>().text_size = Some(Box::new(handler));
}

/// Applies the launch's locale: a BCP 47 tag like `de-DE`. Registered and
/// called as [`on_accent`] is.
pub fn on_locale(cx: &mut App, handler: impl FnOnce(&str, &mut Window, &mut App) + 'static) {
    cx.default_global::<Handlers>().locale = Some(Box::new(handler));
}

/// Called by `slate::application()` and `slate::hidden()`, before the app
/// runs: forces the launch's appearance before the first window opens.
pub(crate) fn build() {
    APPEARANCE.store(true, Ordering::SeqCst);
    let Some(appearance) = crate::look().appearance() else {
        return;
    };
    #[cfg(target_os = "macos")]
    crate::mac::appear_at_launch(appearance);
    #[cfg(not(target_os = "macos"))]
    let _ = appearance;
}

/// Called as the main window attaches: calls the handlers the launch has a
/// value for, and notes what the app took.
pub(crate) fn attach(window: &mut Window, cx: &mut App) {
    let look = crate::look();
    // Taken out, so one registered after this is never called.
    let handlers = std::mem::take(cx.default_global::<Handlers>());
    let mut report = Report::default();
    report.took(Key::Time, look.get(Key::Time));
    report.took(Key::Zone, look.get(Key::Zone));
    if APPEARANCE.load(Ordering::SeqCst) {
        report.took(Key::Appearance, look.get(Key::Appearance));
    }
    if let Some(handler) = handlers.accent {
        report.took(Key::Accent, look.get(Key::Accent));
        if let Some(accent) = look.accent() {
            handler(accent, window, cx);
        }
    }
    if let Some(handler) = handlers.text_size {
        report.took(Key::TextSize, look.get(Key::TextSize));
        if let Some(scale) = look.text_size() {
            handler(scale, window, cx);
        }
    }
    if let Some(handler) = handlers.locale {
        report.took(Key::Locale, look.get(Key::Locale));
        if let Some(locale) = look.locale() {
            handler(locale, window, cx);
        }
    }
    let _ = REPORT.set(report);
}

/// What the app took, once its main window attached.
pub(crate) fn report() -> Option<Report> {
    REPORT.get().cloned()
}
