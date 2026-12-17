//! The AppKit calls that hide a window, read and choose its menus, and send
//! events to the native views an app lays over GPUI's. This, the hooks that
//! hide every other window in `windows.rs`, the web views' pages in
//! `page.rs` and their pictures in `snapshot.rs` are the only unsafe
//! code in Slate, so apps that forbid `unsafe_code` can still run hidden.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use objc::declare::ClassDecl;
use objc::runtime::{BOOL, Class, NO, Object, Sel, YES};
use objc::{class, msg_send, sel, sel_impl};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::keys::AppKitKey;
use crate::menus::{self, MenuItem};
use crate::page::{Act, PageElement};
use crate::steps::NodeValue;
use crate::tree::{Frame, Node, Tree};

pub(crate) type Id = *mut Object;

/// `kCGDesktopWindowLevelKey` from CoreGraphics' `CGWindowLevel.h`.
const DESKTOP_WINDOW_LEVEL_KEY: i32 = 2;

// NSWindowCollectionBehavior bits.
const CAN_JOIN_ALL_SPACES: usize = 1 << 0;
const STATIONARY: usize = 1 << 4;
const IGNORES_CYCLE: usize = 1 << 6;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowLevelForKey(key: i32) -> i32;
}

#[link(name = "objc")]
unsafe extern "C" {
    pub(crate) fn object_setClass(object: Id, class: *const Class) -> *const Class;
    fn sel_getName(selector: *const c_void) -> *const c_char;
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NSPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NSSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NSRect {
    pub origin: NSPoint,
    pub size: NSSize,
}

/// One level below the desktop picture: nothing at this level is ever seen,
/// yet the window keeps its backing store and can still be captured. This is
/// -2147483624 on macOS 15 and 26.
pub fn below_desktop_level() -> i32 {
    // SAFETY: a pure lookup of a constant table in CoreGraphics.
    unsafe { CGWindowLevelForKey(DESKTOP_WINDOW_LEVEL_KEY) - 1 }
}

/// Puts the window below the desktop, lets clicks go through it, and keeps it
/// out of window cycling and Mission Control. Returns its window number
/// (the CGWindowID `screencapture -l` takes).
///
/// Moving the window off screen isn't enough: macOS clamps a titled window
/// back until a strip of it shows, even from (-20000, -20000).
pub fn hide(window: &impl HasWindowHandle) -> Result<u32, String> {
    let ns_window = ns_window(window)?;
    // SAFETY: `ns_window` is the live NSWindow behind a GPUI window, on the
    // main thread GPUI runs on.
    unsafe { conceal(ns_window) };
    window_number(window)
}

/// What [`hide`] does to a window, for any NSWindow.
///
/// # Safety
///
/// `ns_window` must be a live NSWindow, and this called on the main thread.
pub(crate) unsafe fn conceal(ns_window: Id) {
    // SAFETY: plain NSWindow setters, as the caller promised.
    unsafe {
        let _: () = msg_send![ns_window, setLevel: below_desktop_level() as isize];
        let _: () = msg_send![ns_window, setIgnoresMouseEvents: YES];
        let behavior: usize = msg_send![ns_window, collectionBehavior];
        let behavior = behavior | CAN_JOIN_ALL_SPACES | STATIONARY | IGNORES_CYCLE;
        let _: () = msg_send![ns_window, setCollectionBehavior: behavior];
        let _: () = msg_send![ns_window, setExcludedFromWindowsMenu: YES];
    }
}

/// Makes GPUI treat the window as the key window, without macOS making it
/// key or activating the app, so the app in front keeps focus.
///
/// GPUI hides focus from a window that isn't key: focus listeners see no
/// focused element, text fields hide their cursor and selection, and on macOS
/// nothing shows hover. A window below the desktop in an app that never
/// activates is never key, so Slate swaps this one window's class for a
/// subclass whose `isKeyWindow` says YES (the way key-value observing swaps
/// classes), then tells GPUI's window delegate the window became key. GPUI
/// reads `isKeyWindow` there and marks the window active. AppKit's own key
/// window and the frontmost app don't change.
///
/// It's made the app's main window too: GPUI sends menu bar choices to the
/// main window, and decides from it which menu items are enabled. AppKit has
/// no main window while the app is inactive, as an app under Slate always is,
/// so the app's `mainWindow` answers with this window when AppKit's is nil.
///
/// And it says it can be seen: a web view the app hosts stops drawing in a
/// window macOS reports as covered, as one below the desktop is, and drops
/// what it drew once a shot has read it.
pub fn make_key(window: &impl HasWindowHandle) -> Result<(), String> {
    let ns_window = ns_window(window)?;
    // SAFETY: `ns_window` is the live NSWindow behind a GPUI window, on the
    // main thread. Neither subclass adds ivars, so the window's and the app's
    // layouts are the same under either class, and each only overrides a
    // getter.
    unsafe {
        let class: *const Class = msg_send![ns_window, class];
        let class = &*class;
        if !class.name().starts_with(KEY_PREFIX) {
            object_setClass(ns_window, key_subclass(class)?);
        }
        let _: () = msg_send![ns_window, makeMainWindow];
        MAIN.store(ns_window, Ordering::Relaxed);
        let app: Id = msg_send![class!(NSApplication), sharedApplication];
        let app_class: *const Class = msg_send![app, class];
        let app_class = &*app_class;
        if !app_class.name().starts_with(MAIN_PREFIX) {
            object_setClass(app, main_subclass(app_class)?);
        }
        let center: Id = msg_send![class!(NSNotificationCenter), defaultCenter];
        let _: () = msg_send![center, postNotificationName: ns_string("NSWindowDidChangeOcclusionStateNotification")
            object: ns_window];
        let delegate: Id = msg_send![ns_window, delegate];
        if delegate.is_null() {
            return Err("the window has no delegate to tell".into());
        }
        let responds: BOOL = msg_send![delegate, respondsToSelector: sel!(windowDidBecomeKey:)];
        if responds != YES {
            return Err("the window's delegate doesn't handle windowDidBecomeKey:".into());
        }
        let nil: Id = std::ptr::null_mut();
        let _: () = msg_send![delegate, windowDidBecomeKey: nil];
    }
    Ok(())
}

/// Moves the key window [`make_key`] made to `window`, when the app has one:
/// the window it was on goes back to its own class and GPUI is told it
/// resigned key, so only the window a test names shows focus and takes
/// keys. Does nothing when Slate made no window key, or `window` is it.
pub fn follow_key(window: &impl HasWindowHandle) -> Result<(), String> {
    let ns_window = ns_window(window)?;
    let key = MAIN.load(Ordering::Relaxed);
    if key.is_null() || key == ns_window {
        return Ok(());
    }
    // SAFETY: `key` is used only once it's found among the app's open
    // windows, so it's a live NSWindow; its superclass is its class before
    // `make_key` swapped it, which has the same layout. On the main thread.
    unsafe {
        let app: Id = msg_send![class!(NSApplication), sharedApplication];
        let windows: Id = msg_send![app, windows];
        let index: usize = msg_send![windows, indexOfObjectIdenticalTo: key];
        if index != NOT_FOUND {
            let class: *const Class = msg_send![key, class];
            let class = &*class;
            if class.name().starts_with(KEY_PREFIX)
                && let Some(superclass) = class.superclass()
            {
                object_setClass(key, superclass);
            }
            let delegate: Id = msg_send![key, delegate];
            if !delegate.is_null() {
                let responds: BOOL = msg_send![delegate, respondsToSelector: sel!(windowDidResignKey:)];
                if responds == YES {
                    let nil: Id = std::ptr::null_mut();
                    let _: () = msg_send![delegate, windowDidResignKey: nil];
                }
            }
        }
    }
    make_key(window)
}

const KEY_PREFIX: &str = "SlateKey_";

/// `NSWindowOcclusionStateVisible`.
const OCCLUSION_VISIBLE: usize = 1 << 1;

/// `SlateKey_<class>`: the window's own class with `isKeyWindow` answering YES
/// and `occlusionState` saying it can be seen.
fn key_subclass(superclass: &Class) -> Result<&'static Class, String> {
    let name = format!("{KEY_PREFIX}{}", superclass.name());
    if let Some(class) = Class::get(&name) {
        return Ok(class);
    }
    let mut decl = ClassDecl::new(&name, superclass).ok_or_else(|| format!("couldn't declare {name}"))?;
    extern "C" fn is_key_window(_: &Object, _: Sel) -> BOOL {
        YES
    }
    // SAFETY: the method's signature matches `-(BOOL)isKeyWindow`.
    unsafe { decl.add_method(sel!(isKeyWindow), is_key_window as extern "C" fn(&Object, Sel) -> BOOL) };
    extern "C" fn occlusion_state(_: &Object, _: Sel) -> usize {
        OCCLUSION_VISIBLE
    }
    // SAFETY: the method's signature matches
    // `-(NSWindowOcclusionState)occlusionState`, an NSUInteger.
    unsafe { decl.add_method(sel!(occlusionState), occlusion_state as extern "C" fn(&Object, Sel) -> usize) };
    Ok(decl.register())
}

/// Whether [`appear_at_launch`] makes the app dark, else light.
static DARK: AtomicBool = AtomicBool::new(false);

/// Makes the app light or dark from launch, before its first window opens:
/// it sets `NSApp.appearance`, as GPUI's `App::set_window_appearance` does,
/// as AppKit says the app will finish launching. The app isn't running yet
/// when it's built, and GPUI makes `NSApp` (its own subclass of
/// NSApplication) as it starts to run, so Slate waits for that.
pub fn appear_at_launch(appearance: crate::look::Appearance) {
    DARK.store(appearance == crate::look::Appearance::Dark, Ordering::SeqCst);
    let Some(class) = launch_observer() else {
        eprintln!("slate: couldn't set the app's appearance: no observer class");
        return;
    };
    // SAFETY: plain NSObject and NSNotificationCenter calls. The center
    // doesn't retain its observer, and the observer is never released, so
    // it lives for the whole launch.
    unsafe {
        let observer: Id = msg_send![class, new];
        let center: Id = msg_send![class!(NSNotificationCenter), defaultCenter];
        let nil: Id = std::ptr::null_mut();
        let _: () = msg_send![center, addObserver: observer
            selector: sel!(slateWillFinishLaunching:)
            name: ns_string("NSApplicationWillFinishLaunchingNotification")
            object: nil];
    }
}

/// `SlateLaunchObserver`, an NSObject that sets the app's appearance when
/// told the app will finish launching.
fn launch_observer() -> Option<&'static Class> {
    const NAME: &str = "SlateLaunchObserver";
    if let Some(class) = Class::get(NAME) {
        return Some(class);
    }
    let mut decl = ClassDecl::new(NAME, class!(NSObject))?;
    extern "C" fn will_finish_launching(_: &Object, _: Sel, _: Id) {
        let name = if DARK.load(Ordering::SeqCst) { "NSAppearanceNameDarkAqua" } else { "NSAppearanceNameAqua" };
        // SAFETY: AppKit posts this on the main thread once `NSApp` exists.
        unsafe {
            let app: Id = msg_send![class!(NSApplication), sharedApplication];
            let appearance: Id = msg_send![class!(NSAppearance), appearanceNamed: ns_string(name)];
            let _: () = msg_send![app, setAppearance: appearance];
        }
    }
    // SAFETY: the method's signature matches a notification observer's
    // `-(void)slateWillFinishLaunching:(NSNotification *)note`.
    unsafe {
        decl.add_method(sel!(slateWillFinishLaunching:), will_finish_launching as extern "C" fn(&Object, Sel, Id));
    }
    Some(decl.register())
}

/// The hidden window, for the app's `mainWindow` to answer with.
static MAIN: AtomicPtr<Object> = AtomicPtr::new(std::ptr::null_mut());

const MAIN_PREFIX: &str = "SlateMain_";

/// `NSNotFound`.
const NOT_FOUND: usize = isize::MAX as usize;

/// `SlateMain_<class>`: the app's own class with `mainWindow` answering the
/// hidden window when AppKit has no main window, while that window is open.
fn main_subclass(superclass: &Class) -> Result<&'static Class, String> {
    let name = format!("{MAIN_PREFIX}{}", superclass.name());
    if let Some(class) = Class::get(&name) {
        return Ok(class);
    }
    let mut decl = ClassDecl::new(&name, superclass).ok_or_else(|| format!("couldn't declare {name}"))?;
    extern "C" fn main_window(this: &Object, _: Sel) -> Id {
        // SAFETY: `this` is the app, whose class is a `SlateMain_` subclass,
        // so its superclass has `mainWindow`. The hidden window is compared
        // by pointer against the app's open windows before it's handed out,
        // so a closed one is never returned.
        unsafe {
            let Some(superclass) = this.class().superclass() else {
                return std::ptr::null_mut();
            };
            let main: Id = msg_send![super(this, superclass), mainWindow];
            let hidden = MAIN.load(Ordering::Relaxed);
            if !main.is_null() || hidden.is_null() {
                return main;
            }
            let windows: Id = msg_send![this, windows];
            let index: usize = msg_send![windows, indexOfObjectIdenticalTo: hidden];
            if index == NOT_FOUND { std::ptr::null_mut() } else { hidden }
        }
    }
    // SAFETY: the method's signature matches `-(NSWindow *)mainWindow`.
    unsafe { decl.add_method(sel!(mainWindow), main_window as extern "C" fn(&Object, Sel) -> Id) };
    Ok(decl.register())
}

/// The window's number, the CGWindowID other tools know it by.
pub fn window_number(window: &impl HasWindowHandle) -> Result<u32, String> {
    let ns_window = ns_window(window)?;
    // SAFETY: as in `hide`.
    let number: isize = unsafe { msg_send![ns_window, windowNumber] };
    u32::try_from(number).map_err(|_| format!("the window has no number yet ({number})"))
}

/// The window's GPUI view, for [`present`] and for finding the native views
/// laid over it.
#[derive(Clone, Copy)]
pub struct View(Id);

impl View {
    pub fn of(window: &impl HasWindowHandle) -> Result<Self, String> {
        content_view(window).map(Self)
    }

    /// GPUI's NSView.
    pub(crate) fn id(self) -> Id {
        self.0
    }
}

/// Makes GPUI draw and present a frame now. A window below the desktop is
/// occluded, and GPUI stops its display link for occluded windows, so without
/// this the window keeps showing the frame from before it was hidden.
///
/// GPUI's view answers `displayLayer:` by running the window's frame callback,
/// which updates the App: call this while nothing in the App is borrowed (not
/// inside `update_window`), and while the window is still open.
pub fn present(view: View) {
    // SAFETY: `view.0` is GPUI's live NSView (the caller hasn't let the window
    // close since `View::of`), and GPUI ignores the layer argument.
    unsafe {
        let nil: Id = std::ptr::null_mut();
        let _: () = msg_send![view.0, displayLayer: nil];
    }
}

/// The selectors of the menu items GPUI makes from the app's own menus. The
/// rest (Services, Enter Full Screen and the like) are macOS's.
const APP_ITEM_ACTIONS: [&str; 5] = ["handleGPUIMenuItem:", "cut:", "copy:", "paste:", "selectAll:"];

fn main_menu() -> Result<Id, String> {
    // SAFETY: the shared NSApplication exists while GPUI runs, on its thread.
    let menu: Id = unsafe { msg_send![class!(NSApplication), sharedApplication] };
    let menu: Id = unsafe { msg_send![menu, mainMenu] };
    if menu.is_null() { Err("the app has no menu bar".into()) } else { Ok(menu) }
}

/// The menu bar as macOS would show it now: each menu is updated the way it
/// is when it opens, which asks the app which items are enabled.
///
/// Updating a menu runs GPUI's menu validation, which updates the App: call
/// this while nothing in the App is borrowed, as with [`present`].
pub fn menu_bar() -> Result<Vec<MenuItem>, String> {
    Ok(read_menu(main_menu()?))
}

/// Chooses the item at the end of `path` (menu titles, then the item's), as
/// clicking it in the menu bar would. Refuses a disabled item and macOS's
/// own items. Borrows the App like [`menu_bar`].
pub fn choose_menu(path: &[&str]) -> Result<(), String> {
    let mut menu = main_menu()?;
    let mut place = "the menu bar".to_string();
    for (depth, wanted) in path.iter().enumerate() {
        update(menu);
        let items = visible_items(menu);
        let Some(item) = items.iter().copied().find(|item| item_title(*item) == *wanted) else {
            let titles: Vec<String> =
                items.iter().map(|item| item_title(*item)).filter(|title| !title.is_empty()).collect();
            return Err(format!("{place} has no {wanted:?}; it has {}", titles.join(", ")));
        };
        // SAFETY: `item` is a live item of `menu`, on the main thread.
        let submenu: Id = unsafe { msg_send![item, submenu] };
        if depth + 1 < path.len() {
            if submenu.is_null() {
                return Err(format!("{wanted:?} in {place} is an item, not a menu"));
            }
            menu = submenu;
            place = format!("{wanted:?}");
            continue;
        }
        if !submenu.is_null() {
            return Err(format!("{wanted:?} is a menu; name an item in it"));
        }
        // SAFETY: as above. Performing the item sends its action the way a
        // click in the menu bar does.
        unsafe {
            let enabled: BOOL = msg_send![item, isEnabled];
            if enabled != YES {
                return Err(format!("{wanted:?} in {place} is disabled"));
            }
            let action = action_name(item);
            if !APP_ITEM_ACTIONS.contains(&action.as_str()) {
                return Err(format!("{wanted:?} is one of macOS's own items ({action}), not the app's"));
            }
            let index: isize = msg_send![menu, indexOfItem: item];
            let _: () = msg_send![menu, performActionForItemAtIndex: index];
        }
    }
    Ok(())
}

fn update(menu: Id) {
    // SAFETY: `menu` is a live NSMenu, on the main thread.
    unsafe {
        let _: () = msg_send![menu, update];
    }
}

fn visible_items(menu: Id) -> Vec<Id> {
    // SAFETY: `menu` is a live NSMenu and every index is below its count.
    unsafe {
        let count: isize = msg_send![menu, numberOfItems];
        (0..count)
            .map(|index| -> Id { msg_send![menu, itemAtIndex: index] })
            .filter(|item| {
                let hidden: BOOL = msg_send![*item, isHidden];
                hidden != YES
            })
            .collect()
    }
}

fn read_menu(menu: Id) -> Vec<MenuItem> {
    update(menu);
    visible_items(menu).into_iter().map(read_item).collect()
}

fn read_item(item: Id) -> MenuItem {
    // SAFETY: `item` is a live NSMenuItem, on the main thread.
    unsafe {
        let separator: BOOL = msg_send![item, isSeparatorItem];
        if separator == YES {
            return MenuItem { separator: true, ..MenuItem::default() };
        }
        let key: Id = msg_send![item, keyEquivalent];
        let mask: usize = msg_send![item, keyEquivalentModifierMask];
        let enabled: BOOL = msg_send![item, isEnabled];
        let state: isize = msg_send![item, state];
        let submenu: Id = msg_send![item, submenu];
        MenuItem {
            title: item_title(item),
            separator: false,
            shortcut: menus::shortcut(&string(key), mask),
            enabled: enabled == YES,
            checked: state == 1,
            items: if submenu.is_null() { Vec::new() } else { read_menu(submenu) },
        }
    }
}

/// An item's title, or its menu's for a menu bar item that has none.
fn item_title(item: Id) -> String {
    // SAFETY: `item` is a live NSMenuItem.
    unsafe {
        let title: Id = msg_send![item, title];
        let title = string(title);
        let submenu: Id = msg_send![item, submenu];
        if !title.is_empty() || submenu.is_null() {
            return title;
        }
        let title: Id = msg_send![submenu, title];
        string(title)
    }
}

fn action_name(item: Id) -> String {
    // SAFETY: `item` is a live NSMenuItem; a selector's name is a static C string.
    unsafe {
        let action: *const c_void = msg_send![item, action];
        if action.is_null() {
            return String::new();
        }
        CStr::from_ptr(sel_getName(action)).to_string_lossy().into_owned()
    }
}

fn string(text: Id) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: `text` is a live NSString; its UTF-8 copy lives as long as it.
    unsafe {
        let utf8: *const c_char = msg_send![text, UTF8String];
        if utf8.is_null() { String::new() } else { CStr::from_ptr(utf8).to_string_lossy().into_owned() }
    }
}

/// The main bundle's `CFBundleIdentifier`, `CFBundleName`,
/// `CFBundleShortVersionString` and `CFBundleVersion`, each empty when the
/// app has no `Info.plist` or doesn't set it, like an example run by Cargo.
pub fn bundle_info() -> [String; 4] {
    // SAFETY: the main bundle and its info dictionary live as long as the
    // app; `objectForInfoDictionaryKey:` gives nil or an object it owns.
    unsafe {
        let bundle: Id = msg_send![class!(NSBundle), mainBundle];
        let value = |key: &str| -> String {
            if bundle.is_null() {
                return String::new();
            }
            let value: Id = msg_send![bundle, objectForInfoDictionaryKey: ns_string(key)];
            let is_string: BOOL = if value.is_null() { NO } else { msg_send![value, isKindOfClass: class!(NSString)] };
            if is_string == YES { string(value) } else { String::new() }
        };
        ["CFBundleIdentifier", "CFBundleName", "CFBundleShortVersionString", "CFBundleVersion"].map(value)
    }
}

pub(crate) fn ns_string(text: &str) -> Id {
    let text = CString::new(text.replace('\0', "")).expect("no NUL is left");
    // SAFETY: `stringWithUTF8String:` copies the C string.
    unsafe { msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()] }
}

/// A pointer button, for [`Native::mouse`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mouse {
    Down,
    Up,
    Dragged,
    Moved,
}

/// A view of the app's own that it laid over GPUI's view, like a `wry` web
/// view, which gets AppKit's events instead of GPUI's.
#[derive(Clone, Copy)]
pub struct Native {
    view: View,
    target: Id,
}

impl View {
    fn window(self) -> Id {
        // SAFETY: `self.0` is GPUI's live view.
        unsafe { msg_send![self.0, window] }
    }

    /// A point of GPUI's window (points from the top left) in AppKit's
    /// window coordinates.
    fn window_point(self, x: f32, y: f32) -> NSPoint {
        // SAFETY: `self.0` is GPUI's live view; these only convert geometry.
        unsafe {
            let flipped: BOOL = msg_send![self.0, isFlipped];
            let bounds: NSRect = msg_send![self.0, bounds];
            let y = if flipped == YES { f64::from(y) } else { bounds.size.height - f64::from(y) };
            let nil: Id = std::ptr::null_mut();
            msg_send![self.0, convertPoint: NSPoint { x: f64::from(x), y } toView: nil]
        }
    }

    /// The app's own view at a point of the window, when it isn't GPUI's.
    pub fn native_at(self, x: f32, y: f32) -> Option<Native> {
        let point = self.window_point(x, y);
        // SAFETY: as in `window_point`; `hitTest:` takes a point in the
        // superview's coordinates and returns a view or nil.
        unsafe {
            let superview: Id = msg_send![self.0, superview];
            let point: NSPoint = if superview.is_null() {
                point
            } else {
                let nil: Id = std::ptr::null_mut();
                msg_send![superview, convertPoint: point fromView: nil]
            };
            let hit: Id = msg_send![self.0, hitTest: point];
            self.native(hit)
        }
    }

    /// The app's own view with the keyboard, when it isn't GPUI's.
    pub fn native_keys(self) -> Option<Native> {
        // SAFETY: the window's first responder is a live object or nil.
        let responder: Id = unsafe { msg_send![self.window(), firstResponder] };
        self.native(responder)
    }

    fn native(self, view: Id) -> Option<Native> {
        if view.is_null() || view == self.0 {
            return None;
        }
        // SAFETY: `view` is a live NSResponder; only views answer
        // `isDescendantOf:`, so check it's one first.
        unsafe {
            let is_view: BOOL = msg_send![view, isKindOfClass: class!(NSView)];
            if is_view != YES {
                return None;
            }
            let inside: BOOL = msg_send![view, isDescendantOf: self.0];
            (inside == YES).then_some(Native { view: self, target: view })
        }
    }

    /// Gives the keyboard back to GPUI's view, as a click on it would.
    pub fn take_keys(self) {
        if self.native_keys().is_some() {
            // SAFETY: GPUI's live view in its own window.
            unsafe {
                let _: BOOL = msg_send![self.window(), makeFirstResponder: self.0];
            }
        }
    }
}

impl Native {
    /// Sends the view a left button event at a point of the window, as the
    /// window would. A press gives the view the keyboard when it takes it.
    pub fn mouse(self, kind: Mouse, x: f32, y: f32, flags: usize, clicks: isize) {
        let (event_type, selector): (usize, Sel) = match kind {
            Mouse::Down => (1, sel!(mouseDown:)),
            Mouse::Up => (2, sel!(mouseUp:)),
            Mouse::Moved => (5, sel!(mouseMoved:)),
            Mouse::Dragged => (6, sel!(mouseDragged:)),
        };
        let window = self.view.window();
        let location = self.view.window_point(x, y);
        // SAFETY: a mouse event built for this window, sent to a live view in
        // it with the selector the window would use, on the main thread.
        unsafe {
            let number: isize = msg_send![window, windowNumber];
            let nil: Id = std::ptr::null_mut();
            let pressure: f32 = if kind == Mouse::Up { 0.0 } else { 1.0 };
            let event: Id = msg_send![class!(NSEvent), mouseEventWithType: event_type location: location
                modifierFlags: flags timestamp: uptime() windowNumber: number context: nil eventNumber: 0isize
                clickCount: clicks pressure: pressure];
            if kind == Mouse::Down {
                let takes: BOOL = msg_send![self.target, acceptsFirstResponder];
                if takes == YES {
                    let _: BOOL = msg_send![window, makeFirstResponder: self.target];
                }
            }
            let _: Id = msg_send![self.target, performSelector: selector withObject: event];
        }
    }

    /// Presses and releases a key. A key with Command or Control goes to the
    /// window's views and then the menu bar as a key equivalent first, the
    /// way AppKit sends it; else to the view with the keyboard.
    pub fn key(self, key: &AppKitKey) {
        let window = self.view.window();
        let event = |event_type: usize| -> Id {
            // SAFETY: a key event built for this window.
            unsafe {
                let number: isize = msg_send![window, windowNumber];
                let nil: Id = std::ptr::null_mut();
                msg_send![class!(NSEvent), keyEventWithType: event_type location: NSPoint { x: 0.0, y: 0.0 }
                    modifierFlags: key.flags timestamp: uptime() windowNumber: number context: nil
                    characters: ns_string(&key.characters) charactersIgnoringModifiers: ns_string(&key.ignoring)
                    isARepeat: NO keyCode: key.code]
            }
        };
        let (down, up) = (event(10), event(11));
        // SAFETY: live window, menu and responder, on the main thread.
        unsafe {
            if key.is_equivalent() {
                let handled: BOOL = msg_send![window, performKeyEquivalent: down];
                if handled == YES {
                    return;
                }
                if let Ok(menu) = main_menu() {
                    let handled: BOOL = msg_send![menu, performKeyEquivalent: down];
                    if handled == YES {
                        return;
                    }
                }
            }
            let target: Id = msg_send![window, firstResponder];
            let target = if target.is_null() { self.target } else { target };
            let _: () = msg_send![target, keyDown: down];
            let _: () = msg_send![target, keyUp: up];
        }
    }
}

/// Seconds since the Mac started, the clock NSEvent timestamps use.
fn uptime() -> f64 {
    // SAFETY: a plain getter on the process info singleton.
    unsafe {
        let info: Id = msg_send![class!(NSProcessInfo), processInfo];
        msg_send![info, systemUptime]
    }
}

/// The smallest size the window's content takes, in points: the app's own
/// minimum, or zero when it set none.
pub fn min_size(window: &impl HasWindowHandle) -> Result<crate::Size, String> {
    let ns_window = ns_window(window)?;
    // SAFETY: `ns_window` is the live window; `contentMinSize` returns an NSSize.
    let min: NSSize = unsafe { msg_send![ns_window, contentMinSize] };
    Ok(crate::Size { width: min.width as f32, height: min.height as f32 })
}

/// Asks the window for its accessibility children, as a screen reader does.
/// GPUI builds each window's accessibility tree only once something has, so
/// until then it has none. Says whether this was the window's first time,
/// when the app needs a frame to build the tree.
pub fn wake_accessibility(window: &impl HasWindowHandle) -> Result<bool, String> {
    static WOKE: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());
    let ns_window = ns_window(window)?;
    // SAFETY: `ns_window` is the live window. Its number is unique for the
    // session, unlike its address, which a later window can reuse.
    let number: isize = unsafe { msg_send![ns_window, windowNumber] };
    let mut woke = WOKE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if woke.contains(&number) {
        return Ok(false);
    }
    // AccessKit sits on the window's content view, which hosts GPUI's own.
    let view = accessibility_root(window)?;
    // SAFETY: `view` is the live content view; the answer is an autoreleased
    // array we don't keep.
    let _: Id = unsafe { msg_send![view, accessibilityChildren] };
    woke.push(number);
    Ok(true)
}

/// The window's accessibility tree as macOS reads it, and the elements it
/// read, which a node's `handle` indexes. The elements are autoreleased: act
/// on them before control goes back to the run loop.
pub struct Accessibility {
    pub tree: Tree,
    elements: Vec<Id>,
    /// The page elements of the web views' nodes, whose handles come after
    /// the elements' (`page.rs`).
    pages: Vec<PageElement>,
}

/// How deep the walk goes before it stops, against a tree that loops.
const MAX_DEPTH: usize = 64;

/// Reads the accessibility tree under the window's content view, with each
/// frame turned into window points.
pub fn accessibility(window: &impl HasWindowHandle) -> Result<Accessibility, String> {
    let ns_window = ns_window(window)?;
    let root = accessibility_root(window)?;
    // SAFETY: `ns_window` is the live window; `frame` returns an NSRect.
    let content: NSRect = unsafe {
        let frame: NSRect = msg_send![ns_window, frame];
        msg_send![ns_window, contentRectForFrameRect: frame]
    };
    let mut elements = Vec::new();
    let tree = Tree { nodes: read_children(root, content, 0, &mut elements) };
    Ok(Accessibility { tree, elements, pages: Vec::new() })
}

impl Accessibility {
    /// Keeps a page element for a node, and answers the node's handle.
    pub(crate) fn add_page_element(&mut self, element: PageElement) -> usize {
        self.pages.push(element);
        self.elements.len() + self.pages.len() - 1
    }

    /// The page element a node of a web view stands for.
    fn page_element(&self, node: &Node) -> Option<PageElement> {
        node.handle.checked_sub(self.elements.len()).map(|index| self.pages[index])
    }

    /// Presses the node, as VoiceOver does. False when it can't be pressed.
    pub fn press(&self, node: &Node) -> bool {
        if let Some(element) = self.page_element(node) {
            return element.act(Act::Press);
        }
        let element = self.elements[node.handle];
        // SAFETY: `element` was read in this turn of the run loop.
        let pressed: BOOL = unsafe { msg_send![element, accessibilityPerformPress] };
        pressed == YES
    }

    /// Asks for the keyboard focus to move to the node.
    pub fn focus(&self, node: &Node) {
        if let Some(element) = self.page_element(node) {
            element.act(Act::Focus);
            return;
        }
        let element = self.elements[node.handle];
        // SAFETY: `element` was read in this turn of the run loop.
        let _: () = unsafe { msg_send![element, setAccessibilityFocused: YES] };
    }

    /// Gives the node a value, as VoiceOver does: AccessKit hands the app a
    /// `SetValue` action with the text or the number. Whether the app took it
    /// shows in the node's value once it has drawn.
    pub fn set_value(&self, node: &Node, value: &NodeValue) {
        if let Some(element) = self.page_element(node) {
            element.act(Act::SetValue(value));
            return;
        }
        let element = self.elements[node.handle];
        // SAFETY: `element` was read in this turn of the run loop; the value
        // is an autoreleased NSString or NSNumber, kept by the element if it
        // wants it.
        unsafe {
            let value: Id = match value {
                NodeValue::Text(text) => ns_string(text),
                NodeValue::Number(number) => msg_send![class!(NSNumber), numberWithDouble: *number],
            };
            let _: () = msg_send![element, setAccessibilityValue: value];
        }
    }
}

fn read_children(element: Id, content: NSRect, depth: usize, elements: &mut Vec<Id>) -> Vec<Node> {
    if depth > MAX_DEPTH {
        return Vec::new();
    }
    // SAFETY: `element` is a live accessibility element; `accessibilityChildren`
    // answers an NSArray or nil.
    let children: Id = unsafe { msg_send![element, accessibilityChildren] };
    if children.is_null() {
        return Vec::new();
    }
    // SAFETY: `children` is an NSArray.
    let count: usize = unsafe { msg_send![children, count] };
    (0..count)
        .map(|index| {
            // SAFETY: `index` is below the array's count.
            let child: Id = unsafe { msg_send![children, objectAtIndex: index] };
            read_node(child, content, depth, elements)
        })
        .collect()
}

fn read_node(element: Id, content: NSRect, depth: usize, elements: &mut Vec<Id>) -> Node {
    let handle = elements.len();
    elements.push(element);
    // SAFETY: `element` is a live accessibility element (an AccessKit node);
    // every getter here is part of NSAccessibility and answers nil, an
    // NSString, an NSNumber, a BOOL or an NSRect.
    let (role, id, label, raw_value, frame, enabled, focused, selected, can_press, can_focus, can_set) = unsafe {
        let allowed = |selector: Sel| -> bool {
            let allowed: BOOL = msg_send![element, isAccessibilitySelectorAllowed: selector];
            allowed == YES
        };
        let role: Id = msg_send![element, accessibilityRole];
        let id: Id = msg_send![element, accessibilityIdentifier];
        let title: Id = msg_send![element, accessibilityTitle];
        let value: Id = msg_send![element, accessibilityValue];
        let frame: NSRect = msg_send![element, accessibilityFrame];
        let enabled: BOOL = msg_send![element, isAccessibilityEnabled];
        let focused: BOOL = msg_send![element, isAccessibilityFocused];
        // AccessKit answers it for an item in a list, table or tab bar.
        let selected = allowed(sel!(isAccessibilitySelected)).then(|| {
            let selected: BOOL = msg_send![element, isAccessibilitySelected];
            selected == YES
        });
        (
            string(role),
            string(id),
            string(title),
            value,
            frame,
            enabled == YES,
            focused == YES,
            selected,
            allowed(sel!(accessibilityPerformPress)),
            allowed(sel!(setAccessibilityFocused:)),
            allowed(sel!(setAccessibilityValue:)),
        )
    };
    let (value, checked) = read_value(raw_value);
    let mut actions = Vec::new();
    if can_press {
        actions.push("press".to_owned());
    }
    if can_focus {
        actions.push("focus".to_owned());
    }
    if can_set {
        actions.push("set_value".to_owned());
    }
    let role = role.strip_prefix("AX").unwrap_or(&role).to_owned();
    Node {
        node_ref: None,
        mac_role: role.clone(),
        role,
        id: Some(id).filter(|id| !id.is_empty()),
        label: Some(label).filter(|label| !label.is_empty()),
        value,
        hint: None,
        checked,
        selected,
        expanded: None,
        busy: None,
        invalid: None,
        current: None,
        frame: window_frame(frame, content),
        enabled,
        focused,
        hidden: false,
        clipped: false,
        covered: false,
        actions,
        view: None,
        source: None,
        children: read_children(element, content, depth + 1, elements),
        handle,
    }
}

/// An element's value: text, a number, or (from AccessKit, for a toggle or a
/// tab) a boolean, which is whether it's checked.
fn read_value(value: Id) -> (Option<String>, Option<bool>) {
    if value.is_null() {
        return (None, None);
    }
    // SAFETY: `value` is a live NSString or NSNumber.
    unsafe {
        let is_string: BOOL = msg_send![value, isKindOfClass: class!(NSString)];
        if is_string == YES {
            return (Some(string(value)), None);
        }
        let is_number: BOOL = msg_send![value, isKindOfClass: class!(NSNumber)];
        if is_number != YES {
            return (None, None);
        }
        let kind: *const c_char = msg_send![value, objCType];
        if !kind.is_null() && CStr::from_ptr(kind).to_bytes() == b"c" {
            let on: BOOL = msg_send![value, boolValue];
            return (None, Some(on == YES));
        }
        let text: Id = msg_send![value, stringValue];
        (Some(string(text)), None)
    }
}

/// A frame in screen coordinates (from the bottom left of the main screen) as
/// window points from the content's top left.
fn window_frame(frame: NSRect, content: NSRect) -> Frame {
    let top = content.origin.y + content.size.height;
    Frame {
        x: (frame.origin.x - content.origin.x) as f32,
        y: (top - (frame.origin.y + frame.size.height)) as f32,
        width: frame.size.width as f32,
        height: frame.size.height as f32,
    }
}

/// The content view, where AccessKit answers for the window.
fn accessibility_root(window: &impl HasWindowHandle) -> Result<Id, String> {
    let ns_window = ns_window(window)?;
    // SAFETY: `ns_window` is the live window.
    let view: Id = unsafe { msg_send![ns_window, contentView] };
    if view.is_null() { Err("the window has no content view".into()) } else { Ok(view) }
}

fn content_view(window: &impl HasWindowHandle) -> Result<Id, String> {
    let handle = window.window_handle().map_err(|error| format!("no window handle: {error}"))?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err("not an AppKit window".into());
    };
    Ok(handle.ns_view.as_ptr() as Id)
}

fn ns_window(window: &impl HasWindowHandle) -> Result<Id, String> {
    let view = content_view(window)?;
    // SAFETY: `view` is the window's live content view.
    let ns_window: Id = unsafe { msg_send![view, window] };
    if ns_window.is_null() { Err("the view has no window yet".into()) } else { Ok(ns_window) }
}

/// An NSWindow, held while it's open: `slate pick` places its overlay over
/// the window it picks in, outside either one's GPUI update.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Panel(Id);

impl Panel {
    pub(crate) fn of(window: &impl HasWindowHandle) -> Result<Self, String> {
        ns_window(window).map(Self)
    }

    /// The content's place on screen, the rect the window's tree frames
    /// count from.
    fn content(self) -> NSRect {
        // SAFETY: `self.0` is a live NSWindow (the caller keeps it open), on
        // the main thread; both getters answer an NSRect.
        unsafe {
            let frame: NSRect = msg_send![self.0, frame];
            msg_send![self.0, contentRectForFrameRect: frame]
        }
    }
}

// NSWindowStyleMask: a borderless panel that never activates the app.
const BORDERLESS: usize = 0;
const NONACTIVATING_PANEL: usize = 1 << 7;
/// `NSWindowAbove`.
const ABOVE: isize = 1;

/// Makes `overlay` a borderless, shadowless window that lets every click
/// through to what's under it, lays it over `main`'s content, at `main`'s
/// level, and makes it a child of `main`, so it moves with it and stays just
/// above it, never above other apps' windows.
pub(crate) fn lay_over(overlay: Panel, main: Panel) {
    // SAFETY: both are live NSWindows on the main thread; plain setters.
    unsafe {
        let _: () = msg_send![overlay.0, setStyleMask: BORDERLESS | NONACTIVATING_PANEL];
        let _: () = msg_send![overlay.0, setIgnoresMouseEvents: YES];
        let _: () = msg_send![overlay.0, setHasShadow: NO];
        // A panel hides when its app isn't the active one; this one stays
        // with the window it's over.
        let _: () = msg_send![overlay.0, setHidesOnDeactivate: NO];
        let level: isize = msg_send![main.0, level];
        let _: () = msg_send![overlay.0, setLevel: level];
        let _: () = msg_send![main.0, addChildWindow: overlay.0 ordered: ABOVE];
    }
    follow(overlay, main);
}

/// Moves `overlay` onto `main`'s content when it isn't there: after `main`
/// is resized, or moved to a screen of another scale.
pub(crate) fn follow(overlay: Panel, main: Panel) {
    let content = main.content();
    let same = |a: NSRect, b: NSRect| {
        (a.origin.x - b.origin.x).abs() < 0.5
            && (a.origin.y - b.origin.y).abs() < 0.5
            && (a.size.width - b.size.width).abs() < 0.5
            && (a.size.height - b.size.height).abs() < 0.5
    };
    // SAFETY: as in `lay_over`. The overlay is borderless, so its frame is
    // its content.
    unsafe {
        let frame: NSRect = msg_send![overlay.0, frame];
        if !same(frame, content) {
            let _: () = msg_send![overlay.0, setFrame: content display: YES];
        }
    }
}

/// Left clicks a person made in the window `slate pick` watches, since it
/// started, waiting to be picked up.
static PICK_CLICKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

// NSEventMask and NSEventType values for the left button, and the option key
// of NSEventModifierFlags.
const LEFT_DOWN: u64 = 1;
const LEFT_UP: u64 = 2;
const OPTION: usize = 1 << 19;

/// Keeps a person's left clicks in `main` from the app while `slate pick`
/// runs, and counts each for [`take_pick_click`]. An option-click goes to
/// the app as ever, so a person can still use it to get to a screen.
pub(crate) fn watch_clicks(main: Panel) {
    let window = main.0 as usize;
    let handler = block2::RcBlock::new(move |event: *mut c_void| -> *mut c_void {
        let event = event.cast::<Object>();
        // SAFETY: AppKit hands the handler a live NSEvent, on the main
        // thread; these getters work on every mouse event.
        let (kind, flags, on): (u64, usize, Id) =
            unsafe { (msg_send![event, type], msg_send![event, modifierFlags], msg_send![event, window]) };
        if on as usize != window || flags & OPTION != 0 {
            return event.cast();
        }
        if kind == LEFT_UP {
            PICK_CLICKS.fetch_add(1, Ordering::Relaxed);
        }
        std::ptr::null_mut()
    });
    let mask: u64 = (1 << LEFT_DOWN) | (1 << LEFT_UP);
    // SAFETY: on the main thread; AppKit copies the block and keeps the
    // monitor until it's removed, which it never is: `slate pick` lasts as
    // long as the app.
    unsafe {
        let handler = block2::RcBlock::as_ptr(&handler).cast::<c_void>();
        let _: Id = msg_send![class!(NSEvent), addLocalMonitorForEventsMatchingMask: mask handler: handler];
    }
}

/// A mouse event AppKit is about to hand the window `slate record` watches,
/// as it has it: `x` and `y` from the window's bottom left.
pub(crate) struct Seen {
    pub kind: SeenKind,
    /// `buttonNumber`: 0 is the left, 1 the right, 2 the middle.
    pub button: i64,
    pub x: f64,
    pub y: f64,
    pub clicks: usize,
    pub flags: usize,
}

pub(crate) enum SeenKind {
    Down,
    Up,
    Dragged,
    /// `scrollingDeltaX` and `Y`, in points when `precise` (a trackpad),
    /// else in lines (a wheel).
    Scroll {
        dx: f64,
        dy: f64,
        precise: bool,
    },
}

// NSEventType values, each also its bit in an NSEventMask.
const RIGHT_DOWN: u64 = 3;
const RIGHT_UP: u64 = 4;
const LEFT_DRAGGED: u64 = 6;
const RIGHT_DRAGGED: u64 = 7;
const SCROLL_WHEEL: u64 = 22;
const OTHER_DOWN: u64 = 25;
const OTHER_UP: u64 = 26;
const OTHER_DRAGGED: u64 = 27;

/// Hands each mouse button and wheel event a person makes in `main` to `on`
/// before the window gets it, and keeps it from the window when `on` says
/// so. For `slate record`, which lasts as long as the app.
pub(crate) fn watch_mouse(main: Panel, on: impl Fn(&Seen) -> bool + 'static) {
    let window = main.0 as usize;
    let handler = block2::RcBlock::new(move |event: *mut c_void| -> *mut c_void {
        let ns_event = event.cast::<Object>();
        // SAFETY: AppKit hands the handler a live NSEvent, on the main
        // thread; these getters work on every event the mask lets through.
        let (kind, flags, on_window, at): (u64, usize, Id, NSPoint) = unsafe {
            (
                msg_send![ns_event, type],
                msg_send![ns_event, modifierFlags],
                msg_send![ns_event, window],
                msg_send![ns_event, locationInWindow],
            )
        };
        if on_window as usize != window {
            return event;
        }
        let seen_kind = match kind {
            LEFT_DOWN | RIGHT_DOWN | OTHER_DOWN => SeenKind::Down,
            LEFT_UP | RIGHT_UP | OTHER_UP => SeenKind::Up,
            LEFT_DRAGGED | RIGHT_DRAGGED | OTHER_DRAGGED => SeenKind::Dragged,
            SCROLL_WHEEL => {
                // SAFETY: as above; a scroll wheel event has these.
                let (dx, dy, precise): (f64, f64, BOOL) = unsafe {
                    (
                        msg_send![ns_event, scrollingDeltaX],
                        msg_send![ns_event, scrollingDeltaY],
                        msg_send![ns_event, hasPreciseScrollingDeltas],
                    )
                };
                SeenKind::Scroll { dx, dy, precise: precise != NO }
            }
            _ => return event,
        };
        let (button, clicks): (i64, i64) = match seen_kind {
            SeenKind::Scroll { .. } => (0, 0),
            // SAFETY: as above; a mouse button event has these.
            _ => unsafe { (msg_send![ns_event, buttonNumber], msg_send![ns_event, clickCount]) },
        };
        let seen = Seen { kind: seen_kind, button, x: at.x, y: at.y, clicks: clicks.max(0) as usize, flags };
        if on(&seen) { std::ptr::null_mut() } else { event }
    });
    let mask: u64 = [LEFT_DOWN, LEFT_UP, RIGHT_DOWN, RIGHT_UP, LEFT_DRAGGED, RIGHT_DRAGGED, SCROLL_WHEEL]
        .into_iter()
        .chain([OTHER_DOWN, OTHER_UP, OTHER_DRAGGED])
        .fold(0, |mask, kind| mask | (1 << kind));
    // SAFETY: on the main thread; AppKit copies the block and keeps the
    // monitor until it's removed, which it never is.
    unsafe {
        let handler = block2::RcBlock::as_ptr(&handler).cast::<c_void>();
        let _: Id = msg_send![class!(NSEvent), addLocalMonitorForEventsMatchingMask: mask handler: handler];
    }
}

/// Whether a person clicked in the window `slate pick` watches since the
/// last time this was asked.
pub(crate) fn take_pick_click() -> bool {
    PICK_CLICKS.swap(0, Ordering::Relaxed) > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_turn_into_window_points_from_the_top_left() {
        let content = NSRect { origin: NSPoint { x: 100., y: 200. }, size: NSSize { width: 800., height: 500. } };
        let button = NSRect { origin: NSPoint { x: 124., y: 408.5 }, size: NSSize { width: 368., height: 46. } };
        assert_eq!(window_frame(button, content), Frame { x: 24., y: 245.5, width: 368., height: 46. });
    }

    #[test]
    fn below_desktop_is_the_level_proven_on_kaepora() {
        assert_eq!(super::below_desktop_level(), -2147483624);
    }
}
