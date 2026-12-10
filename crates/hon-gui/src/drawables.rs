//! How many window-sized buffers the window draws into. gpui keeps up to three so a frame
//! never waits for one while it draws frame after frame, but each is the window's size in
//! pixels: 17 MB for a full-height window on a 14-inch MacBook. Two are enough for a window
//! that's still, so the window gets three while it's drawing and two a second after it stops.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gpui::{App, Window};
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2_app_kit::NSView;
use objc2_foundation::NSSize;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// How long the window is still before its third buffer goes.
const STILL: Duration = Duration::from_secs(1);

thread_local! {
    static LAYER: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Called as each frame is drawn.
pub fn frame(window: &Window, cx: &mut App) {
    LAST.set(Some(Instant::now()));
    if BUSY.get() {
        return;
    }
    let Some(layer) = layer(window) else {
        return;
    };
    BUSY.set(true);
    set(&layer, 3);
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(STILL).await;
            if LAST.get().is_none_or(|t| t.elapsed() >= STILL) {
                break;
            }
        }
        set(&layer, 2);
        release(&layer);
        BUSY.set(false);
    })
    .detach();
}

fn set(layer: &AnyObject, count: usize) {
    let _: () = unsafe { msg_send![layer, setMaximumDrawableCount: count] };
}

/// Has the layer let go of the buffers it isn't showing: a Metal layer keeps its buffers
/// until their size changes, however few it's allowed. Its next frame makes new ones.
fn release(layer: &AnyObject) {
    let size: NSSize = unsafe { msg_send![layer, drawableSize] };
    if size.width < 2.0 || size.height < 2.0 {
        return;
    }
    let nudged = NSSize::new(size.width, size.height - 1.0);
    let _: () = unsafe { msg_send![layer, setDrawableSize: nudged] };
    let _: () = unsafe { msg_send![layer, setDrawableSize: size] };
}

/// The window's Metal layer, found once.
fn layer(window: &Window) -> Option<Retained<AnyObject>> {
    if let Some(layer) = LAYER.with_borrow(Clone::clone) {
        return Some(layer);
    }
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    let layer: Option<Retained<AnyObject>> = unsafe { msg_send![view, layer] };
    let layer = layer?;
    let can: bool = unsafe {
        msg_send![&*layer, respondsToSelector: Sel::register(c"setMaximumDrawableCount:")]
    };
    if !can {
        eprintln!("warning: the window's layer isn't a Metal layer; it keeps three buffers");
        return None;
    }
    LAYER.set(Some(layer.clone()));
    Some(layer)
}
