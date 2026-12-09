//! Downloads: the chapter downloading, the ones waiting, and the ones that failed.
//!
//! Phase B ports this screen; until then it shows its name. The iced version is in git
//! (`crates/hon-gui/src/views.rs` on main: `downloads`, `percent`).

use gpui::{AnyElement, IntoElement};

use super::common::placeholder;
use crate::App;

pub fn downloads(_app: &App) -> AnyElement {
    placeholder("Downloads").into_any_element()
}
