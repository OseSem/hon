//! Text and icons. Both are a `Div` with the text's style set, so a view can go on
//! styling them: `ui::text("Library", 14., theme::SEMI).text_color(c.muted)`.
//!
//! Text wraps at its parent's width; call `.whitespace_nowrap()` (and `.text_ellipsis()`)
//! for a single line, `.line_clamp(n)` for at most n lines.

use gpui::{Div, ParentElement, SharedString, Styled, div, px, relative};

use crate::theme::{self, Font};

pub fn text(s: impl Into<SharedString>, size: f32, font: Font) -> Div {
    font_of(div(), font).text_size(px(size)).child(s.into())
}

/// A Lucide glyph, `size` points tall and wide.
pub fn icon(glyph: char, size: f32) -> Div {
    font_of(div(), theme::ICONS)
        .text_size(px(size))
        .line_height(px(size))
        .flex_none()
        .child(SharedString::from(glyph.to_string()))
}

/// Sets `font` on `e`, for everything inside it.
pub fn font_of<E: Styled>(e: E, font: Font) -> E {
    e.font_family(font.family).font_weight(font.weight)
}

/// Text that keeps to `lines` lines, cutting the rest with an ellipsis.
pub fn clamp(s: impl Into<SharedString>, size: f32, font: Font, lines: usize) -> Div {
    text(s, size, font).line_clamp(lines).text_ellipsis()
}

/// The line height iced used, which hon's spacing was set by.
pub fn line_height() -> gpui::DefiniteLength {
    relative(1.3)
}
