//! The library: saved series, reading, local folders; as a grid of covers or a list.
//!
//! Phase B ports this screen; until then it shows its name. The iced version is in git
//! (`crates/hon-gui/src/views.rs` on main: `library`, `list_rows`, `saved_row`, `saved_card`,
//! `local_row`, `local_card`). The cover grid should be a cached entity over
//! `ui::rows` (one row of cards per list row): see phase-a.md.

use gpui::{AnyElement, IntoElement};

use super::common::placeholder;
use crate::{App, Shelf};

pub fn library(_app: &App, _shelf: Shelf) -> AnyElement {
    placeholder("Library").into_any_element()
}
