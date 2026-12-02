//! Liquid Glass (macOS 26+), or the older frosted view before it, behind the window.
//!
//! winit expects its own view to stay the window's content view, so the glass goes beside
//! it, one level up in the frame view, ordered below. iced then shows it wherever it
//! paints see-through.

use std::cell::RefCell;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSAutoresizingMaskOptions, NSGlassEffectView, NSGlassEffectViewStyle, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowOrderingMode,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

thread_local! {
    /// The glass put in, to take out again.
    static BACKDROP: RefCell<Option<Retained<NSView>>> = const { RefCell::new(None) };
}

/// Puts the glass in or takes it out, and gives the window the palette's light or dark
/// appearance, so the glass, title bar buttons and menus match it.
pub fn apply(window: impl HasWindowHandle, on: bool, light: bool) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
    let handle = window.window_handle().map_err(|e| e.to_string())?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err("not an AppKit window".into());
    };
    let content: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    if let Some(window) = content.window() {
        let name = unsafe {
            if light {
                NSAppearanceNameAqua
            } else {
                NSAppearanceNameDarkAqua
            }
        };
        window.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    }
    BACKDROP.with_borrow_mut(|backdrop| {
        if !on {
            if let Some(view) = backdrop.take() {
                view.removeFromSuperview();
            }
            return Ok(());
        }
        if backdrop.is_some() {
            return Ok(());
        }
        let frame = unsafe { content.superview() }.ok_or("the content view has no frame view")?;
        let bounds = frame.bounds();
        let view: Retained<NSView> = if AnyClass::get(c"NSGlassEffectView").is_some() {
            let view = NSGlassEffectView::initWithFrame(mtm.alloc(), bounds);
            view.setStyle(NSGlassEffectViewStyle::Regular);
            Retained::into_super(view)
        } else {
            let view = NSVisualEffectView::initWithFrame(mtm.alloc(), bounds);
            view.setMaterial(NSVisualEffectMaterial::Sidebar);
            view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            view.setState(NSVisualEffectState::Active);
            Retained::into_super(view)
        };
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        frame.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, Some(content));
        *backdrop = Some(view);
        Ok(())
    })
}
