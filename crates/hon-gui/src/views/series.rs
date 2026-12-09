//! A series' page (its header, facts, description and chapters) and the popup asking which
//! AniList entry it is.
//!
//! Phase B ports these; until then they show their names. The iced version is in git
//! (`crates/hon-gui/src/views.rs` on main: `series`, `chapter_list`, `download_control`,
//! `anilist_button`, `link_popup`, `poster_card`). The chapter list should be a cached
//! entity over `ui::rows`: see phase-a.md.

use gpui::{AnyElement, IntoElement, ParentElement, Styled, div};

use super::common::placeholder;
use crate::{App, SeriesView};

pub fn series(_app: &App, _view: &SeriesView) -> AnyElement {
    placeholder("Series").into_any_element()
}

/// Asks which AniList entry the series is, over `screen`.
pub fn link_popup(
    screen: AnyElement,
    _p: &crate::tracking::Picking,
    _view: &SeriesView,
) -> AnyElement {
    div()
        .relative()
        .size_full()
        .child(screen)
        .child(placeholder("Link").absolute().top_0().left_0())
        .into_any_element()
}
