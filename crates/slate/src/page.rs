//! The web views an app lays over its GPUI view, and the pages they show,
//! read into the accessibility tree.
//!
//! AccessKit answers only for GPUI's own nodes, so a `wry` WKWebView is
//! missing from the tree macOS gives in the app's process: walked in-process
//! it's an empty group, since its page lives in WebKit's content process.
//! So Slate asks the page itself. Before each read of the tree it runs
//! `page.js` in every web view that shows, with
//! `-[WKWebView evaluateJavaScript:inFrame:inContentWorld:completionHandler:]`
//! in WebKit's default client world, which runs even when the page's own
//! JavaScript is off. The script lists the page's links, buttons, fields,
//! disclosures and the elements with an id, a role or a label, open shadow
//! roots included, and Slate puts them in the window's node under a
//! `WebArea` node for the web view, with their frames in window points.
//! A press, focus or value for one of them goes back to the same element
//! through the client world.
//!
//! The WebKit calls here are unsafe code, like `mac.rs`'s.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_void};
use std::rc::Rc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use gpui_kit::{AnyWindowHandle, AppContext as _, AsyncApp};
use objc::runtime::{BOOL, Class, Object, YES};
use objc::{class, msg_send, sel, sel_impl};
use serde::Deserialize;

use crate::mac::{Accessibility, NSPoint, NSRect, View};
use crate::steps::NodeValue;
use crate::tree::{Frame, Node};

type Id = *mut Object;

/// The script that reads a page.
const READ: &str = include_str!("page.js");

/// How long a page gets to answer. It takes milliseconds, so running out
/// means it's busy or gone, and the web view's node shows nothing in it.
const TIMEOUT: Duration = Duration::from_secs(2);

/// How often to look for the answers while waiting.
const POLL: Duration = Duration::from_millis(5);

/// A web view the app hosts, and where it shows in the window.
pub struct WebView {
    pub(crate) view: Id,
    /// In points from the window's top left.
    pub(crate) frame: NSRect,
    /// Its own alpha times its ancestors' up to GPUI's view.
    pub(crate) opacity: f32,
}

impl View {
    /// The web views laid over GPUI's view that show: not hidden, not
    /// fully transparent and not empty. They come in the order AppKit draws
    /// them, back first.
    pub fn web_views(self) -> Vec<WebView> {
        let Some(class) = Class::get("WKWebView") else {
            // WebKit isn't loaded, so the app has no web view.
            return Vec::new();
        };
        let mut found = Vec::new();
        collect(self, self.id(), class, &mut found);
        found
    }
}

fn collect(gpui: View, parent: Id, class: &Class, found: &mut Vec<WebView>) {
    // SAFETY: `parent` is a live view in GPUI's view's tree, on the main
    // thread; `subviews` is an NSArray of views, read within its count.
    unsafe {
        let subviews: Id = msg_send![parent, subviews];
        let count: usize = msg_send![subviews, count];
        for index in 0..count {
            let view: Id = msg_send![subviews, objectAtIndex: index];
            let hidden: BOOL = msg_send![view, isHiddenOrHasHiddenAncestor];
            if hidden == YES {
                continue;
            }
            let is_web: BOOL = msg_send![view, isKindOfClass: class];
            if is_web != YES {
                collect(gpui, view, class, found);
                continue;
            }
            if let Some(web) = web_view(gpui, view) {
                found.push(web);
            }
        }
    }
}

fn web_view(gpui: View, view: Id) -> Option<WebView> {
    // SAFETY: `view` is a live web view inside GPUI's view; these read
    // geometry and alpha, and walk superviews up to GPUI's view.
    unsafe {
        let bounds: NSRect = msg_send![view, bounds];
        let rect: NSRect = msg_send![view, convertRect: bounds toView: gpui.id()];
        let flipped: BOOL = msg_send![gpui.id(), isFlipped];
        let gpui_bounds: NSRect = msg_send![gpui.id(), bounds];
        let top = if flipped == YES {
            rect.origin.y - gpui_bounds.origin.y
        } else {
            gpui_bounds.origin.y + gpui_bounds.size.height - (rect.origin.y + rect.size.height)
        };
        let frame = NSRect { origin: NSPoint { x: rect.origin.x - gpui_bounds.origin.x, y: top }, size: rect.size };
        let mut opacity = 1.0;
        let mut at = view;
        while !at.is_null() && at != gpui.id() {
            let alpha: f64 = msg_send![at, alphaValue];
            opacity *= alpha;
            at = msg_send![at, superview];
        }
        let shows = opacity > 0.0 && frame.size.width > 0.0 && frame.size.height > 0.0;
        shows.then_some(WebView { view, frame, opacity: opacity as f32 })
    }
}

/// What a web view's page said, or why it said nothing.
pub(crate) struct Page {
    view: Id,
    read: Result<Read, String>,
}

/// `page.js`'s answer.
#[derive(Debug, Default, Deserialize)]
struct Read {
    title: String,
    nodes: Vec<PageNode>,
}

/// One element the script found, its frame in CSS pixels from the web
/// view's top left.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PageNode {
    i: u32,
    role: String,
    mac: String,
    id: Option<String>,
    label: Option<String>,
    value: Option<String>,
    checked: Option<bool>,
    selected: Option<bool>,
    expanded: Option<bool>,
    busy: Option<bool>,
    invalid: Option<bool>,
    current: Option<bool>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    enabled: bool,
    focused: bool,
    hidden: bool,
    actions: Vec<String>,
    children: Vec<PageNode>,
}

/// An element of a page that a node of the tree stands for: the web view
/// and the element's place in `globalThis.slatePage`, or none for the web
/// view's own node.
#[derive(Clone, Copy)]
pub(crate) struct PageElement {
    view: Id,
    index: Option<u32>,
}

/// Reads the page in every web view of the window that shows, waiting for
/// each to answer. Runs while nothing in the App is borrowed: WebKit answers
/// on the main thread, between turns of the run loop.
pub(crate) async fn read(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<Vec<Page>, String> {
    let readings = cx
        .update_window(handle, |_, window, _| {
            let view = View::of(window)?;
            Ok::<_, String>(view.web_views().iter().map(|web| (web.view, evaluate(web.view, READ))).collect::<Vec<_>>())
        })
        .map_err(|error| format!("the window is gone: {error}"))??;
    let start = Instant::now();
    let mut pages: Vec<Option<Page>> = readings.iter().map(|_| None).collect();
    loop {
        for ((view, answer), page) in readings.iter().zip(&mut pages) {
            if page.is_none()
                && let Some(answer) = answer.borrow_mut().take()
            {
                let read = answer.and_then(|json: String| {
                    serde_json::from_str(&json).map_err(|error| format!("the page's answer didn't read: {error}"))
                });
                *page = Some(Page { view: *view, read });
            }
        }
        if pages.iter().all(Option::is_some) || start.elapsed() > TIMEOUT {
            break;
        }
        cx.background_executor().timer(POLL).await;
    }
    Ok(readings
        .iter()
        .zip(pages)
        .map(|((view, _), page)| {
            page.unwrap_or_else(|| Page { view: *view, read: Err(format!("the page didn't answer in {TIMEOUT:?}")) })
        })
        .collect())
}

/// What a script answered: its result as text, or the error.
type Answer = Rc<RefCell<Option<Result<String, String>>>>;

/// Runs a script in the web view's page, in WebKit's default client world.
/// The answer comes later, on the main thread.
fn evaluate(view: Id, script: &str) -> Answer {
    let answer: Answer = Rc::new(RefCell::new(None));
    let handed = answer.clone();
    let handler = RcBlock::new(move |result: *mut c_void, error: *mut c_void| {
        let (result, error) = (result.cast::<Object>(), error.cast::<Object>());
        let said = if error.is_null() { Ok(string(result)) } else { Err(describe(error)) };
        handed.replace(Some(said));
    });
    // SAFETY: a live WKWebView on the main thread. WebKit copies the handler
    // block and calls it once, on the main thread, with the script's result
    // (an NSString here, or nil) or an NSError. The script is an
    // autoreleased NSString WebKit copies.
    unsafe {
        let world: Id = msg_send![class!(WKContentWorld), defaultClientWorld];
        let nil: Id = std::ptr::null_mut();
        let handler = RcBlock::as_ptr(&handler).cast::<c_void>();
        let _: () = msg_send![view, evaluateJavaScript: ns_string(script) inFrame: nil inContentWorld: world
            completionHandler: handler];
    }
    answer
}

impl Accessibility {
    /// Puts each web view that shows in the window's node, after GPUI's
    /// nodes since it's drawn over them, as a `WebArea` holding what its
    /// page said. Frames are read now, so they're where the views are as
    /// the tree is read.
    pub(crate) fn add_pages(&mut self, view: View, pages: &[Page]) {
        let mut areas = Vec::new();
        for web in view.web_views() {
            let Some(page) = pages.iter().find(|page| page.view == web.view) else {
                continue;
            };
            let frame = Frame {
                x: web.frame.origin.x as f32,
                y: web.frame.origin.y as f32,
                width: web.frame.size.width as f32,
                height: web.frame.size.height as f32,
            };
            let zoom = page_zoom(web.view);
            let handle = self.add_page_element(PageElement { view: web.view, index: None });
            let (title, nodes) = match &page.read {
                Ok(read) => (Some(read.title.clone()).filter(|title| !title.is_empty()), read.nodes.as_slice()),
                Err(_) => (None, [].as_slice()),
            };
            let children = nodes.iter().map(|node| self.page_node(web.view, node, frame, zoom)).collect();
            areas.push(Node {
                role: "WebArea".into(),
                mac_role: "WebArea".into(),
                label: title,
                frame,
                enabled: true,
                children,
                handle,
                ..Node::default()
            });
        }
        match self.tree.nodes.first_mut() {
            Some(window) => window.children.extend(areas),
            None => self.tree.nodes.extend(areas),
        }
    }

    fn page_node(&mut self, view: Id, node: &PageNode, area: Frame, zoom: f64) -> Node {
        let handle = self.add_page_element(PageElement { view, index: Some(node.i) });
        let children = node.children.iter().map(|child| self.page_node(view, child, area, zoom)).collect();
        Node {
            node_ref: None,
            role: node.role.clone(),
            mac_role: node.mac.clone(),
            id: node.id.clone().filter(|id| !id.is_empty()),
            label: node.label.clone().filter(|label| !label.is_empty()),
            value: node.value.clone(),
            hint: None,
            checked: node.checked,
            selected: node.selected,
            expanded: node.expanded,
            busy: node.busy,
            invalid: node.invalid,
            current: node.current,
            frame: Frame {
                x: area.x + (node.x * zoom) as f32,
                y: area.y + (node.y * zoom) as f32,
                width: (node.width * zoom) as f32,
                height: (node.height * zoom) as f32,
            },
            enabled: node.enabled,
            focused: node.focused,
            hidden: node.hidden,
            clipped: false,
            covered: false,
            actions: node.actions.clone(),
            view: None,
            source: None,
            children,
            handle,
        }
    }
}

/// How many points a CSS pixel of the page takes.
fn page_zoom(view: Id) -> f64 {
    // SAFETY: a live WKWebView; `pageZoom` (macOS 11) answers a CGFloat.
    unsafe {
        let answers: BOOL = msg_send![view, respondsToSelector: sel!(pageZoom)];
        if answers != YES {
            return 1.0;
        }
        let zoom: f64 = msg_send![view, pageZoom];
        if zoom > 0.0 { zoom } else { 1.0 }
    }
}

/// What a step can do to a page's element, through the client world. Each
/// runs as soon as WebKit gets to it, before the next read of the page.
pub(crate) enum Act<'a> {
    Press,
    Focus,
    SetValue(&'a NodeValue),
}

impl PageElement {
    /// Acts on the element. False for the web view's own node, which has
    /// none of these.
    pub(crate) fn act(self, act: Act) -> bool {
        let Some(index) = self.index else {
            return false;
        };
        let body = match act {
            Act::Press => "el.click();".to_owned(),
            Act::Focus => {
                // The web view takes the keyboard, so keys and typing go to
                // the page, as they would after a click on it.
                // SAFETY: a live WKWebView in its window, on the main thread.
                unsafe {
                    let window: Id = msg_send![self.view, window];
                    if !window.is_null() {
                        let _: BOOL = msg_send![window, makeFirstResponder: self.view];
                    }
                }
                "el.focus();".to_owned()
            }
            Act::SetValue(value) => {
                let text = match value {
                    NodeValue::Text(text) => text.clone(),
                    NodeValue::Number(number) => number.to_string(),
                };
                let text = serde_json::to_string(&text).unwrap_or_else(|_| "\"\"".into());
                format!("{SET_VALUE} slateSetValue(el, {text});")
            }
        };
        let script = format!(
            "(() => {{ const el = (globalThis.slatePage || [])[{index}]; if (!el || !el.isConnected) return false; \
             {body} return true; }})()"
        );
        drop(evaluate(self.view, &script));
        true
    }
}

/// Sets a field's value the way typing would show it to the page's own
/// scripts: through the element's own setter, then `input` and `change`.
/// A select takes an option's value or its text.
const SET_VALUE: &str = "const slateSetValue = (el, text) => { \
    if (el.tagName === 'SELECT') { \
      const option = [...el.options].find((o) => o.value === text) \
        || [...el.options].find((o) => o.text.trim() === text); \
      if (option) el.value = option.value; \
    } else { \
      const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype; \
      Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, text); \
    } \
    el.dispatchEvent(new Event('input', { bubbles: true })); \
    el.dispatchEvent(new Event('change', { bubbles: true })); \
  };";

fn ns_string(text: &str) -> Id {
    // SAFETY: `initWithBytes:length:encoding:` copies the UTF-8 bytes;
    // `autorelease` hands the string to the run loop's pool.
    unsafe {
        let string: Id = msg_send![class!(NSString), alloc];
        let string: Id = msg_send![string, initWithBytes: text.as_ptr().cast::<c_void>() length: text.len()
            encoding: 4usize];
        msg_send![string, autorelease]
    }
}

/// An NSString's text, or empty for nil or another kind of object.
fn string(text: Id) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: `text` is a live object; only an NSString answers `UTF8String`,
    // and its UTF-8 copy lives as long as it.
    unsafe {
        let is_string: BOOL = msg_send![text, isKindOfClass: class!(NSString)];
        if is_string != YES {
            return String::new();
        }
        let utf8: *const c_char = msg_send![text, UTF8String];
        if utf8.is_null() { String::new() } else { CStr::from_ptr(utf8).to_string_lossy().into_owned() }
    }
}

/// An NSError's description.
pub(crate) fn describe(error: Id) -> String {
    if error.is_null() {
        return "no error either".into();
    }
    // SAFETY: `error` is a live NSError; its description is an NSString.
    let text: Id = unsafe { msg_send![error, localizedDescription] };
    let text = string(text);
    if text.is_empty() { "an error with no description".into() } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_script_answers() {
        let json = r#"{"title": "Mail", "nodes": [{"i": 0, "role": "Link", "mac": "Link", "x": 4, "y": 8,
            "width": 40, "height": 16, "enabled": true, "focused": false, "hidden": false,
            "actions": ["press", "focus"], "label": "Open", "children": []}]}"#;
        let read: Read = serde_json::from_str(json).unwrap();
        assert_eq!(read.title, "Mail");
        assert_eq!(read.nodes[0].role, "Link");
        assert_eq!(read.nodes[0].label.as_deref(), Some("Open"));
        assert_eq!(read.nodes[0].actions, ["press", "focus"]);
    }
}
