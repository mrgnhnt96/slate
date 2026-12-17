//! The calls an app makes: four lines around opening its main window.

use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::{
    ActivationPolicy, AnyWindowHandle, App, AppContext as _, Application, AsyncApp, Bounds, Window, WindowBounds,
    WindowOptions, WindowingRequest, px, size,
};

use crate::protocol::{Config, IMAGE_FILE, Shot};

/// The settings for this run, read once from the environment.
pub fn config() -> &'static Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    CONFIG.get_or_init(Config::from_env)
}

/// Whether this run is hidden (`SLATE=1`).
pub fn enabled() -> bool {
    config().enabled
}

/// `gpui_kit::application()`, which under Slate starts as an accessory app:
/// no Dock icon, no menu bar, and never the frontmost app. Launched with an
/// appearance (`SLATE_APPEARANCE`), it's light or dark before its first
/// window opens, as `App::set_window_appearance` makes it.
pub fn application() -> Application {
    hidden(gpui_kit::application())
}

/// Makes an app built some other way start as an accessory app under Slate,
/// in the appearance it was launched with, as [`application`] does.
///
/// Under Slate, every window the app opens from then on (popouts, panels,
/// settings, second windows) opens hidden below the desktop, is never key to
/// macOS, and keeps drawing, and the app never activates.
pub fn hidden(app: Application) -> Application {
    crate::apply::build();
    if !enabled() {
        return app;
    }
    #[cfg(target_os = "macos")]
    crate::windows::hide_every_window();
    app.with_windowing(WindowingRequest::Headless)
}

/// The main window's options. Under Slate the window doesn't take focus, and
/// it gets the size the `slate` command asked for (`SLATE_SIZE`), if any.
/// Unchanged otherwise.
pub fn window_options(mut options: WindowOptions, cx: &App) -> WindowOptions {
    let config = config();
    if !config.enabled {
        return options;
    }
    options.focus = false;
    options.show = true;
    if let Some(wanted) = config.size {
        let bounds = Bounds::centered(None, size(px(wanted.width), px(wanted.height)), cx);
        options.window_bounds = Some(WindowBounds::Windowed(bounds));
    }
    options
}

/// Call from the main window's build closure in `open_window`.
///
/// For the main window, the first one, it first calls the handlers the app
/// registered with `slate::look::on_accent` and the rest for what the launch
/// sets (`docs/time-and-look.md`).
///
/// It serves the window on the Mac's loopback for `slate` to read and drive
/// (`docs/protocol.md`), and says where on stderr: always in a debug build,
/// and in a release build only when launched with `SLATE_TOKEN`.
///
/// Under Slate it also hides the window below the desktop, where it keeps
/// drawing but is never seen and lets clicks through. Launched by
/// `slate drive` with a token and serving, it then waits for the steps to
/// come over the server. Otherwise, once `SLATE_WAIT` is up, it plays the
/// steps file (`SLATE_STEPS`) and quits the app, or, when the `slate`
/// command is waiting for a single shot (`SLATE_DIR`), takes it.
pub fn attach(window: &mut Window, cx: &mut App) {
    let config = config();
    // The first window the app attaches is the one it serves.
    static SERVED: AtomicBool = AtomicBool::new(false);
    let main = !SERVED.swap(true, Ordering::SeqCst);
    if main {
        crate::apply::attach(window, cx);
    }
    let serving = main && crate::server::start(window.window_handle(), cx);
    if !config.enabled {
        // `slate pick` and `slate record` run the app shown, with the
        // overlay.
        #[cfg(target_os = "macos")]
        if main && (crate::pick::enabled() || crate::record::enabled()) {
            crate::record::start(window, cx);
            crate::pick::start(window, cx);
        }
        return;
    }
    // Backs up `application()` for apps that start some other way. Set after
    // launch, it can show a Dock icon for a moment first.
    cx.set_activation_policy(ActivationPolicy::Accessory);
    // Backs up `application()` too: the app's other windows open hidden.
    #[cfg(target_os = "macos")]
    crate::windows::hide_every_window();
    #[cfg(target_os = "macos")]
    if let Err(problem) = crate::mac::hide(window) {
        eprintln!("slate: couldn't hide the window: {problem}");
    }
    let handle = window.window_handle();
    // Launched with a token, `slate drive` sends the steps over the server
    // when it answers, and reads `SLATE_STEPS` only from a build that
    // doesn't serve.
    let driven = serving && std::env::var(crate::wire::ENV_TOKEN).is_ok();
    if driven || (config.steps.is_some() && config.out.is_some()) {
        // The steps need the window to act as the key window: focus events,
        // text cursors and hover all wait for it.
        #[cfg(target_os = "macos")]
        if let Err(problem) = crate::mac::make_key(window) {
            eprintln!("slate: couldn't make the window act as the key window: {problem}");
        }
    }
    if driven {
        // Frames while the app loads, as for a steps file.
        let wait = config.wait;
        cx.spawn(async move |cx| draw_for(handle, wait, cx).await).detach();
        return;
    }
    if let (Some(steps), Some(out)) = (config.steps.clone(), config.out.clone()) {
        crate::drive::start(handle, steps, out, cx);
        return;
    }
    let Some(dir) = config.dir.clone() else {
        return;
    };
    let wait = config.wait;
    cx.spawn(async move |cx| {
        draw_for(handle, wait, cx).await;
        // A fresh frame last, presented so `screencapture -l` sees it too.
        present(handle, cx);
        let written = shot(handle, &dir.join(IMAGE_FILE), cx)
            .await
            .and_then(|shot| shot.write(&dir).map_err(|error| format!("writing {}: {error}", dir.display())));
        if let Err(problem) = written {
            eprintln!("slate: no shot: {problem}");
        }
    })
    .detach();
}

/// `cx.activate(true)`, except under Slate, where the app must never take
/// focus from the app in front.
pub fn activate(cx: &mut App) {
    if !enabled() {
        cx.activate(true);
    }
}

/// Waits `wait`, drawing and presenting a frame now and every
/// [`SETTLE`](crate::steps::SETTLE) until it's up. A hidden window gets no
/// frames otherwise, so a view the app builds while rendering, and whatever
/// it loads after that, would never show.
pub(crate) async fn draw_for(handle: AnyWindowHandle, wait: Duration, cx: &mut AsyncApp) {
    let start = Instant::now();
    present(handle, cx);
    while let Some(pause) = next_pause(wait, start.elapsed()) {
        cx.background_executor().timer(pause).await;
        present(handle, cx);
    }
}

/// How long to wait before the next frame, `elapsed` into a wait of `wait`,
/// or `None` once it's up.
fn next_pause(wait: Duration, elapsed: Duration) -> Option<Duration> {
    let left = wait.saturating_sub(elapsed);
    (!left.is_zero()).then(|| left.min(crate::steps::SETTLE))
}

/// Has GPUI draw the window and present the frame now. GPUI stops drawing a
/// window below the desktop on its own, since it's occluded.
pub(crate) fn present(handle: AnyWindowHandle, cx: &mut AsyncApp) {
    // Presenting runs the window's frame callback, which updates the App, so
    // it happens outside `update_window`, with nothing awaited in between.
    #[cfg(target_os = "macos")]
    if let Ok(Ok(view)) = cx.update_window(handle, |_, window, _| {
        window.refresh();
        crate::mac::View::of(window)
    }) {
        crate::mac::present(view);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = cx.update_window(handle, |_, window, _| window.refresh());
}

/// Asks the window for a frame the way the display does, without marking
/// it to redraw: it draws only when a view changed or an animation asked
/// for a frame. [`crate::idle`] counts what it draws.
pub(crate) fn offer_frame(handle: AnyWindowHandle, cx: &mut AsyncApp) {
    #[cfg(target_os = "macos")]
    if let Ok(Ok(view)) = cx.update_window(handle, |_, window, _| crate::mac::View::of(window)) {
        crate::mac::present(view);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (handle, cx);
}

/// Describes the window and renders it to `path` when the app can, with the
/// web views it hosts drawn in. When it can't, the shot says why and has no
/// image.
pub(crate) async fn shot(handle: AnyWindowHandle, path: &Path, cx: &mut AsyncApp) -> Result<Shot, String> {
    // The frame and the web views' pictures are taken in one go, then the
    // pictures come in while the app runs on.
    let (mut shot, frame) = cx
        .update_window(handle, |_, window, _| describe(window).map(|shot| (shot, crate::render::start(window))))
        .map_err(|error| format!("the window is gone: {error}"))??;
    // Under `slate pick`, the shot shows the overlay as a person sees it.
    #[cfg(all(feature = "render", target_os = "macos"))]
    let frame = frame.map(|mut frame| {
        if crate::pick::main() == Some(handle)
            && let Some(overlay) = crate::pick::overlay_image(cx)
        {
            frame.lay_over(&overlay);
        }
        frame
    });
    let rendered = match frame {
        Ok(frame) => crate::render::finish(frame, path, cx).await,
        Err(problem) => Err(problem),
    };
    match rendered {
        Ok(()) => shot.image = Some(path.to_path_buf()),
        Err(problem) => shot.render_error = Some(problem),
    }
    Ok(shot)
}

fn describe(window: &Window) -> Result<Shot, String> {
    let viewport = window.viewport_size();
    Ok(Shot {
        window_id: window_id(window)?,
        scale: window.scale_factor(),
        width: f32::from(viewport.width),
        height: f32::from(viewport.height),
        image: None,
        render_error: None,
        look: crate::apply::report(),
    })
}

#[cfg(target_os = "macos")]
fn window_id(window: &Window) -> Result<u32, String> {
    crate::mac::window_number(window)
}

#[cfg(not(target_os = "macos"))]
fn window_id(_: &Window) -> Result<u32, String> {
    Err("Slate captures windows on macOS only".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTLE: Duration = crate::steps::SETTLE;

    #[test]
    fn frames_come_every_settle_until_the_wait_is_up() {
        let wait = Duration::from_millis(120);
        assert_eq!(next_pause(wait, Duration::ZERO), Some(SETTLE));
        assert_eq!(next_pause(wait, Duration::from_millis(100)), Some(Duration::from_millis(20)));
        assert_eq!(next_pause(wait, wait), None);
        assert_eq!(next_pause(wait, Duration::from_secs(1)), None);
    }

    #[test]
    fn no_wait_means_no_pause() {
        assert_eq!(next_pause(Duration::ZERO, Duration::ZERO), None);
    }
}
