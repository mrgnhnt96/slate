//! Pictures of the web views an app lays over its GPUI view, for the
//! `render` feature. GPUI's `render_to_image` draws only GPUI's own scene, so
//! a `wry` WKWebView would come out as the bare background under it. WebKit
//! draws its own picture in the app's process with
//! `-[WKWebView takeSnapshotWithConfiguration:completionHandler:]`, which
//! needs no Screen Recording permission, and Slate lays it over GPUI's.
//!
//! The WebKit and CoreGraphics calls here are unsafe code, like `mac.rs`'s.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use block2::RcBlock;
use objc::runtime::{Object, YES};
use objc::{class, msg_send, sel, sel_impl};

use crate::mac::{NSPoint, NSRect, NSSize};
use crate::page::{WebView, describe};
use crate::render::Layer;

type Id = *mut Object;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: *const c_void;
    fn CGColorSpaceCreateWithName(name: *const c_void) -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGContextSetInterpolationQuality(context: *mut c_void, quality: i32);
    fn CGContextDrawImage(context: *mut c_void, rect: NSRect, image: *mut c_void);
    fn CGContextRelease(context: *mut c_void);
}

// `kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big`: bytes R, G, B,
// A, with the colour already multiplied by the alpha.
const RGBA_PREMULTIPLIED: u32 = 1 | (4 << 12);
const INTERPOLATION_HIGH: i32 = 3;

/// A web view's picture on its way: WebKit hands it over on the main thread
/// once it has drawn it.
pub struct Snapshot {
    result: Rc<RefCell<Option<Result<Layer, String>>>>,
}

impl Snapshot {
    /// The picture, once WebKit has handed it over.
    pub fn take(&self) -> Option<Result<Layer, String>> {
        self.result.borrow_mut().take()
    }
}

impl WebView {
    /// Asks WebKit for the web view's picture, at `scale` device pixels per
    /// point, placed where the view shows in the window.
    pub fn snapshot(&self, scale: f32) -> Snapshot {
        let result = Rc::new(RefCell::new(None));
        let scale = f64::from(scale);
        let left = (self.frame.origin.x * scale).round();
        let top = (self.frame.origin.y * scale).round();
        let width = ((self.frame.origin.x + self.frame.size.width) * scale).round() - left;
        let height = ((self.frame.origin.y + self.frame.size.height) * scale).round() - top;
        let place = Place { x: left as i32, y: top as i32, width: width as u32, height: height as u32 };
        let opacity = self.opacity;
        let handed = result.clone();
        let handler = RcBlock::new(move |image: *mut c_void, error: *mut c_void| {
            let (image, error) = (image.cast::<Object>(), error.cast::<Object>());
            let layer = if image.is_null() {
                Err(format!("WebKit gave no picture: {}", describe(error)))
            } else {
                pixels(image, place).map(|pixels| Layer {
                    x: place.x,
                    y: place.y,
                    width: place.width,
                    height: place.height,
                    opacity,
                    pixels,
                })
            };
            handed.replace(Some(layer));
        });
        // SAFETY: a live WKWebView on the main thread; WebKit copies the
        // handler block and calls it once, on the main thread, with an
        // NSImage or an NSError. The configuration is retained by `new` and
        // released after the call.
        unsafe {
            let config: Id = msg_send![class!(WKSnapshotConfiguration), new];
            let bounds: NSRect = msg_send![self.view, bounds];
            let _: () = msg_send![config, setRect: bounds];
            let width: Id = msg_send![class!(NSNumber), numberWithDouble: self.frame.size.width];
            let _: () = msg_send![config, setSnapshotWidth: width];
            let _: () = msg_send![config, setAfterScreenUpdates: YES];
            let handler = RcBlock::as_ptr(&handler).cast::<c_void>();
            let _: () = msg_send![self.view, takeSnapshotWithConfiguration: config completionHandler: handler];
            let _: () = msg_send![config, release];
        }
        Snapshot { result }
    }
}

/// Where a picture goes, in device pixels from the window's top left.
#[derive(Clone, Copy)]
struct Place {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

/// The NSImage's pixels at the place's size, as premultiplied sRGB RGBA rows
/// from the top.
fn pixels(image: Id, place: Place) -> Result<Vec<u8>, String> {
    let (width, height) = (place.width as usize, place.height as usize);
    let mut pixels = vec![0u8; width * height * 4];
    if pixels.is_empty() {
        return Ok(pixels);
    }
    // SAFETY: `image` is the live NSImage WebKit handed over. The bitmap
    // context draws into `pixels`, which outlives it and has exactly
    // `height` rows of `width * 4` bytes; the CGImage belongs to the NSImage.
    unsafe {
        let nil: Id = std::ptr::null_mut();
        let no_rect: *const NSRect = std::ptr::null();
        let cg_image: *mut c_void = msg_send![image, CGImageForProposedRect: no_rect context: nil hints: nil];
        if cg_image.is_null() {
            return Err("WebKit's picture has no bitmap".into());
        }
        let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        let context =
            CGBitmapContextCreate(pixels.as_mut_ptr().cast(), width, height, 8, width * 4, space, RGBA_PREMULTIPLIED);
        CGColorSpaceRelease(space);
        if context.is_null() {
            return Err(format!("couldn't make a {width}x{height} bitmap for WebKit's picture"));
        }
        CGContextSetInterpolationQuality(context, INTERPOLATION_HIGH);
        let all =
            NSRect { origin: NSPoint { x: 0.0, y: 0.0 }, size: NSSize { width: width as f64, height: height as f64 } };
        CGContextDrawImage(context, all, cg_image);
        CGContextRelease(context);
    }
    Ok(pixels)
}
