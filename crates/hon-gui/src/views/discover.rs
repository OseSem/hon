//! Discover: what's trending, and the results of a search across the sources.
//!
//! Phase B ports this screen; until then it shows its name. The iced version is in git
//! (`crates/hon-gui/src/views.rs` on main: `discover`, `result_card`, `trend_note`).

use gpui::{AnyElement, IntoElement};

use super::common::placeholder;
use crate::App;

pub fn discover(_app: &App) -> AnyElement {
    placeholder("Discover").into_any_element()
}
