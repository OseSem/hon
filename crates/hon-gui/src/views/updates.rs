//! Updates: new chapters of the library's series, by the day they were found.
//!
//! Phase B ports this screen; until then it shows its name. The iced version is in git
//! (`crates/hon-gui/src/views.rs` on main: `updates`).

use gpui::{AnyElement, IntoElement};

use super::common::placeholder;
use crate::App;

pub fn updates(_app: &App) -> AnyElement {
    placeholder("Updates").into_any_element()
}
