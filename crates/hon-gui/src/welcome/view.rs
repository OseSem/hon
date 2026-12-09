//! The welcome's screens: one card at a time, centered, with the steps marked above it and
//! Back and Continue below.
//!
//! Phase B ports this screen; until then it shows its name. The iced version is in git
//! (`crates/hon-gui/src/welcome/view.rs` on main).

use gpui::{AnyElement, IntoElement};

use super::Welcome;
use crate::App;
use crate::views::common::placeholder;

pub fn view(_app: &App, _w: &Welcome) -> AnyElement {
    placeholder("Welcome").into_any_element()
}
