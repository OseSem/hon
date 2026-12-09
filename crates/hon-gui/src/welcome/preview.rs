//! A small hon, drawn with the real styles, so a look can be judged before it's kept. It
//! reads the palette in use, like the rest of the app, so it changes as soon as a look does.
//!
//! Phase B ports this; until then it shows its name. The iced version is in git
//! (`crates/hon-gui/src/welcome/preview.rs` on main).

use gpui::{AnyElement, IntoElement};

use crate::views::common::placeholder;

#[allow(dead_code, reason = "phase B draws the screens that use these")]
pub fn preview() -> AnyElement {
    placeholder("Preview").into_any_element()
}
