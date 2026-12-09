//! History: every series read, most recently first, under the day it was last read.
//!
//! Phase B ports this screen; until then it shows its name. The iced version is in git
//! (`crates/hon-gui/src/views.rs` on main: `history`). `common::day_of`, `day_label` and
//! `time_of` are ported.

use gpui::{AnyElement, IntoElement};

use super::common::placeholder;
use crate::App;

pub fn history(_app: &App) -> AnyElement {
    placeholder("History").into_any_element()
}
