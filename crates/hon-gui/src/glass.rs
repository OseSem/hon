//! Spike: Liquid Glass (macOS 26+) or the older frosted view behind the window.
//!
//! winit expects its own view to stay the window's content view, so the glass goes beside
//! it, one level up in the frame view, ordered below. iced then shows it wherever it
//! paints see-through.

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSGlassEffectView, NSGlassEffectViewStyle, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowOrderingMode,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub fn apply(window: impl HasWindowHandle, kind: &str) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
    let handle = window.window_handle().map_err(|e| e.to_string())?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err("not an AppKit window".into());
    };
    let content: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    let frame = unsafe { content.superview() }.ok_or("the content view has no frame view")?;
    let bounds = frame.bounds();
    let backdrop: Retained<NSView> = if kind == "vibrancy" {
        let view = NSVisualEffectView::initWithFrame(mtm.alloc(), bounds);
        view.setMaterial(NSVisualEffectMaterial::Sidebar);
        view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        view.setState(NSVisualEffectState::Active);
        Retained::into_super(view)
    } else {
        let view = NSGlassEffectView::initWithFrame(mtm.alloc(), bounds);
        unsafe {
            view.setStyle(if kind == "clear" {
                NSGlassEffectViewStyle::Clear
            } else {
                NSGlassEffectViewStyle::Regular
            });
        }
        Retained::into_super(view)
    };
    backdrop.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    frame.addSubview_positioned_relativeTo(&backdrop, NSWindowOrderingMode::Below, Some(content));
    Ok(())
}
