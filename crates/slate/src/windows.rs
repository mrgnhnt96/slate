//! Keeps every window an app opens under Slate hidden: popouts, panels,
//! settings and second windows, not just the main window the app attaches.
//!
//! An app calls `slate::attach` for its main window only, and its other
//! windows open through GPUI, or AppKit, on their own. So under Slate, before
//! the app runs, this replaces a few of NSWindow's methods for the whole
//! process (NSPanel and GPUI's own window classes inherit them):
//!
//! - ordering a window in (`orderFront:`, `orderBack:`,
//!   `orderFrontRegardless`, `orderWindow:relativeTo:`) first hides it below
//!   the desktop, as [`crate::mac::hide`] does the main window;
//! - `makeKeyAndOrderFront:` only orders the window in, and `makeKeyWindow`
//!   does nothing, so no window is ever key to macOS;
//! - `setLevel:` keeps every window below the desktop, so a floating panel
//!   or a pop-up can't rise above it later;
//!
//! and NSApplication's `activateIgnoringOtherApps:` and `activate` do
//! nothing, so opening a window never brings the app to the front.
//!
//! A GPUI window is also drawn like the main window: its class becomes a
//! subclass that says it can be seen while it's ordered in, and once it's in,
//! GPUI is told its occlusion changed, so GPUI keeps drawing it.
//!
//! The AppKit calls here are unsafe code, like `mac.rs`'s.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::Once;
use std::sync::atomic::{AtomicPtr, Ordering};

use objc::declare::ClassDecl;
use objc::runtime::{BOOL, Class, Imp, Method, NO, Object, Sel, YES, method_setImplementation};
use objc::{class, msg_send, sel, sel_impl};

use crate::mac::{Id, below_desktop_level, conceal, ns_string, object_setClass};

/// `NSWindowOut`, the ordering that takes a window off screen.
const ORDER_OUT: isize = 0;

/// `NSWindowOcclusionStateVisible`.
const OCCLUSION_VISIBLE: usize = 1 << 1;

const HIDDEN_PREFIX: &str = "SlateHidden_";

/// GPUI's window classes, `GPUIWindow` and `GPUIPanel`, start with this.
const GPUI_PREFIX: &str = "GPUI";

/// Under Slate, from now on every window the app orders in is hidden below
/// the desktop and never key, and the app never activates. Safe to call more
/// than once: it replaces the methods the first time only.
pub fn hide_every_window() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Err(problem) = install() {
            eprintln!("slate: couldn't keep the app's other windows hidden: {problem}");
        }
    });
}

/// One replaced method: the selector, the replacement and, when the
/// replacement calls it, where the original implementation is kept.
struct Hook {
    selector: Sel,
    replacement: Imp,
    original: Option<&'static AtomicPtr<c_void>>,
}

static ORDER_WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORDER_FRONT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORDER_BACK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORDER_FRONT_REGARDLESS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SET_LEVEL: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

fn install() -> Result<(), String> {
    type Order = extern "C" fn(&Object, Sel, isize, isize);
    type Sender = extern "C" fn(&Object, Sel, Id);
    type Bare = extern "C" fn(&Object, Sel);
    type Level = extern "C" fn(&Object, Sel, isize);
    type Flag = extern "C" fn(&Object, Sel, BOOL);
    // SAFETY: each replacement's signature matches its selector's:
    // `-(void)orderWindow:(NSWindowOrderingMode)relativeTo:(NSInteger)`,
    // `-(void)orderFront:(id)`, `-(void)orderBack:(id)`,
    // `-(void)orderFrontRegardless`, `-(void)makeKeyAndOrderFront:(id)`,
    // `-(void)makeKeyWindow`, `-(void)setLevel:(NSWindowLevel)`,
    // `-(void)activateIgnoringOtherApps:(BOOL)` and `-(void)activate`. Each
    // is called through an `Imp`, which the runtime casts back the same way.
    let window_hooks = unsafe {
        [
            Hook {
                selector: sel!(orderWindow:relativeTo:),
                replacement: std::mem::transmute::<Order, Imp>(order_window),
                original: Some(&ORDER_WINDOW),
            },
            Hook {
                selector: sel!(orderFront:),
                replacement: std::mem::transmute::<Sender, Imp>(order_front),
                original: Some(&ORDER_FRONT),
            },
            Hook {
                selector: sel!(orderBack:),
                replacement: std::mem::transmute::<Sender, Imp>(order_back),
                original: Some(&ORDER_BACK),
            },
            Hook {
                selector: sel!(orderFrontRegardless),
                replacement: std::mem::transmute::<Bare, Imp>(order_front_regardless),
                original: Some(&ORDER_FRONT_REGARDLESS),
            },
            Hook {
                selector: sel!(makeKeyAndOrderFront:),
                replacement: std::mem::transmute::<Sender, Imp>(make_key_and_order_front),
                original: None,
            },
            Hook {
                selector: sel!(makeKeyWindow),
                replacement: std::mem::transmute::<Bare, Imp>(do_nothing),
                original: None,
            },
            Hook {
                selector: sel!(setLevel:),
                replacement: std::mem::transmute::<Level, Imp>(set_level),
                original: Some(&SET_LEVEL),
            },
        ]
    };
    let app_hooks = unsafe {
        [
            Hook {
                selector: sel!(activateIgnoringOtherApps:),
                replacement: std::mem::transmute::<Flag, Imp>(activate_ignoring_other_apps),
                original: None,
            },
            Hook {
                selector: sel!(activate),
                replacement: std::mem::transmute::<Bare, Imp>(do_nothing),
                original: None,
            },
        ]
    };
    // Every window's hooks or none: a window that's hidden but can still
    // become key, or ordered in without being hidden, is worse than either.
    let window = class!(NSWindow);
    let methods = window_hooks
        .iter()
        .map(|hook| {
            window.instance_method(hook.selector).ok_or_else(|| format!("NSWindow has no {}", hook.selector.name()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (hook, method) in window_hooks.iter().zip(methods) {
        replace(method, hook);
    }
    // `activate` is macOS 14's: an older macOS has only the other one.
    let app = class!(NSApplication);
    for hook in &app_hooks {
        if let Some(method) = app.instance_method(hook.selector) {
            replace(method, hook);
        }
    }
    Ok(())
}

fn replace(method: &Method, hook: &Hook) {
    // SAFETY: `method` is a live method of an AppKit class, its replacement
    // matches its signature (see `install`), and this runs once, on the main
    // thread, before the app has opened a window.
    let original = unsafe { method_setImplementation(method as *const Method as *mut Method, hook.replacement) };
    if let Some(slot) = hook.original {
        slot.store(original as *mut c_void, Ordering::SeqCst);
    }
}

/// The original implementation kept in `slot`, as the function type `F`.
///
/// # Safety
///
/// `F` must be the signature of the method whose original `slot` keeps.
unsafe fn original<F: Copy>(slot: &AtomicPtr<c_void>) -> F {
    let imp = slot.load(Ordering::SeqCst);
    debug_assert!(!imp.is_null(), "a hook runs only once its original is kept");
    // SAFETY: the caller says `F` is the method's signature, and an `Imp` is
    // a function pointer, the size of `F`.
    unsafe { std::mem::transmute_copy::<*mut c_void, F>(&imp) }
}

extern "C" fn order_window(this: &Object, cmd: Sel, mode: isize, other: isize) {
    if mode != ORDER_OUT {
        hide_window(this);
    }
    // SAFETY: the original `orderWindow:relativeTo:`, kept by `install`.
    unsafe { original::<extern "C" fn(&Object, Sel, isize, isize)>(&ORDER_WINDOW)(this, cmd, mode, other) }
}

extern "C" fn order_front(this: &Object, cmd: Sel, sender: Id) {
    hide_window(this);
    // SAFETY: the original `orderFront:`, kept by `install`.
    unsafe { original::<extern "C" fn(&Object, Sel, Id)>(&ORDER_FRONT)(this, cmd, sender) }
}

extern "C" fn order_back(this: &Object, cmd: Sel, sender: Id) {
    hide_window(this);
    // SAFETY: the original `orderBack:`, kept by `install`.
    unsafe { original::<extern "C" fn(&Object, Sel, Id)>(&ORDER_BACK)(this, cmd, sender) }
}

extern "C" fn order_front_regardless(this: &Object, cmd: Sel) {
    hide_window(this);
    // SAFETY: the original `orderFrontRegardless`, kept by `install`.
    unsafe { original::<extern "C" fn(&Object, Sel)>(&ORDER_FRONT_REGARDLESS)(this, cmd) }
}

/// Orders the window in, hidden, without making it key.
extern "C" fn make_key_and_order_front(this: &Object, _: Sel, sender: Id) {
    // SAFETY: `this` is a live NSWindow; `orderFront:` is the hook above.
    unsafe {
        let _: () = msg_send![this, orderFront: sender];
    }
}

/// Keeps every window below the desktop, whatever level it asks for.
extern "C" fn set_level(this: &Object, cmd: Sel, _: isize) {
    // SAFETY: the original `setLevel:`, kept by `install`.
    unsafe { original::<extern "C" fn(&Object, Sel, isize)>(&SET_LEVEL)(this, cmd, below_desktop_level() as isize) }
}

extern "C" fn activate_ignoring_other_apps(_: &Object, _: Sel, _: BOOL) {}

extern "C" fn do_nothing(_: &Object, _: Sel) {}

/// Hides a window as it's ordered in. A GPUI window also becomes a
/// `SlateHidden_` subclass, once, so GPUI keeps drawing it.
fn hide_window(window: &Object) {
    let window = window as *const Object as Id;
    // SAFETY: `window` is the live NSWindow being ordered in, on the main
    // thread AppKit orders windows on.
    unsafe {
        let hidden: BOOL = msg_send![window, respondsToSelector: sel!(slateHidden)];
        if hidden == YES {
            return;
        }
        conceal(window);
        let class: *const Class = msg_send![window, class];
        let class = &*class;
        if !class.name().starts_with(GPUI_PREFIX) {
            return;
        }
        match hidden_subclass(class) {
            Ok(subclass) => {
                object_setClass(window, subclass);
                draw_later(window);
            }
            Err(problem) => eprintln!("slate: a window may not draw while hidden: {problem}"),
        }
    }
}

/// `SlateHidden_<class>`: the window's own class, saying it can be seen while
/// it's ordered in. It adds no ivars, so the window's layout is the same.
fn hidden_subclass(superclass: &Class) -> Result<&'static Class, String> {
    let name = format!("{HIDDEN_PREFIX}{}", superclass.name());
    if let Some(class) = Class::get(&name) {
        return Ok(class);
    }
    let mut decl = ClassDecl::new(&name, superclass).ok_or_else(|| format!("couldn't declare {name}"))?;
    extern "C" fn slate_hidden(_: &Object, _: Sel) -> BOOL {
        YES
    }
    extern "C" fn occlusion_state(this: &Object, _: Sel) -> usize {
        // SAFETY: `this` is a window whose class is, or descends from, a
        // `SlateHidden_` class, whose superclass has `occlusionState`.
        unsafe {
            let visible: BOOL = msg_send![this, isVisible];
            if visible == YES {
                return OCCLUSION_VISIBLE;
            }
            let mut class = this.class();
            while !class.name().starts_with(HIDDEN_PREFIX) {
                let Some(superclass) = class.superclass() else {
                    return 0;
                };
                class = superclass;
            }
            let Some(superclass) = class.superclass() else {
                return 0;
            };
            msg_send![super(this, superclass), occlusionState]
        }
    }
    // SAFETY: the signatures match `-(BOOL)slateHidden` and
    // `-(NSWindowOcclusionState)occlusionState`, an NSUInteger.
    unsafe {
        decl.add_method(sel!(slateHidden), slate_hidden as extern "C" fn(&Object, Sel) -> BOOL);
        decl.add_method(sel!(occlusionState), occlusion_state as extern "C" fn(&Object, Sel) -> usize);
    }
    Ok(decl.register())
}

/// Tells GPUI the window's occlusion changed, on the run loop's next turn,
/// once GPUI has finished opening it: GPUI then reads that it can be seen and
/// starts drawing it. Not done now: GPUI may be in the middle of opening the
/// window, and its handler takes the window's lock.
fn draw_later(window: Id) {
    let Some(drawer) = drawer() else {
        eprintln!("slate: a window may not draw while hidden: no drawer class");
        return;
    };
    // SAFETY: `performSelector:withObject:afterDelay:` retains the class and
    // the window until it runs `+slateDraw:` on the main run loop.
    unsafe {
        let _: () = msg_send![drawer, performSelector: sel!(slateDraw:) withObject: window afterDelay: 0.0f64];
    }
}

/// `SlateDrawer`, whose `+slateDraw:` tells GPUI a window that's still
/// ordered in can be seen.
fn drawer() -> Option<&'static Class> {
    const NAME: &str = "SlateDrawer";
    if let Some(class) = Class::get(NAME) {
        return Some(class);
    }
    let mut decl = ClassDecl::new(NAME, class!(NSObject))?;
    extern "C" fn draw(_: &Class, _: Sel, window: Id) {
        // SAFETY: `window` is the window `draw_later` was given, kept alive
        // by the run loop until now. One that's closed or ordered out since
        // isn't visible, and GPUI isn't told: its handler would start drawing
        // a closed window.
        unsafe {
            let visible: BOOL = msg_send![window, isVisible];
            if visible == NO {
                return;
            }
            let center: Id = msg_send![class!(NSNotificationCenter), defaultCenter];
            let _: () = msg_send![center, postNotificationName: ns_string("NSWindowDidChangeOcclusionStateNotification")
                object: window];
        }
    }
    // SAFETY: the signature matches `+(void)slateDraw:(NSWindow *)window`.
    unsafe { decl.add_class_method(sel!(slateDraw:), draw as extern "C" fn(&Class, Sel, Id)) };
    Some(decl.register())
}
