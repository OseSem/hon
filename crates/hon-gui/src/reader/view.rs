//! What the reader draws: the bars, the pages (strip, pages, zoomed or between chapters),
//! the overlays over them, and the side panels.
//!
//! Phase B ports this screen; until then it shows its name. The iced version is in git
//! (`crates/hon-gui/src/reader/view.rs` on main).

use gpui::{AnyElement, IntoElement};

use super::{ChapterRef, LENS, LENS_ZOOM, Msg, Reader};
use crate::views::common::placeholder;

impl Reader {
    /// The reader in tab `tab`. Its messages go out as `Message::Reader(tab, msg)`; see
    /// [`send`].
    pub fn view(&self, _tab: u64) -> AnyElement {
        placeholder("Reader").into_any_element()
    }
}

/// The handler that sends the reader's `msg` for tab `tab` to `update`.
#[allow(dead_code)]
pub fn send(tab: u64, msg: Msg) -> crate::ui::Handler {
    crate::send(crate::Message::Reader(tab, msg))
}

/// A rectangle, in points or pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect<T> {
    pub x: T,
    pub y: T,
    pub width: T,
    pub height: T,
}

/// How many whole chapters lie between `current` and `next`, when any.
pub(super) fn missing(current: &ChapterRef, next: &ChapterRef) -> Option<u32> {
    let gap = next.number.value().floor() - current.number.value().floor() - 1.0;
    (gap >= 1.0).then_some(gap as u32)
}

/// The part of a page (`size` in pixels, drawn at `rect`) the magnifier shows around `p`.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn lens_region(size: (u32, u32), rect: Rect<f32>, p: gpui::Point<f32>) -> Rect<u32> {
    let (iw, ih) = (size.0 as f32, size.1 as f32);
    let (sx, sy) = (iw / rect.width, ih / rect.height);
    let (w, h) = (
        (LENS / LENS_ZOOM * sx).min(iw),
        (LENS / LENS_ZOOM * sy).min(ih),
    );
    let cx = (p.x - rect.x) * sx;
    let cy = (p.y - rect.y) * sy;
    Rect {
        x: (cx - w / 2.0).clamp(0.0, iw - w) as u32,
        y: (cy - h / 2.0).clamp(0.0, ih - h) as u32,
        width: w as u32,
        height: h as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hon_core::model::{ChapterNo, SourceId};

    fn chapter(n: &str) -> ChapterRef {
        ChapterRef {
            source: SourceId::new("s", "S"),
            id: n.into(),
            number: ChapterNo::parse(n).unwrap(),
            title: None,
            published: None,
        }
    }

    #[test]
    fn missing_chapters_are_counted_whole() {
        assert_eq!(missing(&chapter("10"), &chapter("11")), None);
        assert_eq!(missing(&chapter("10"), &chapter("10.5")), None);
        assert_eq!(missing(&chapter("10.5"), &chapter("11")), None);
        assert_eq!(missing(&chapter("10"), &chapter("13")), Some(2));
    }

    #[test]
    fn the_lens_shows_the_part_of_the_page_under_the_pointer() {
        // A 2000×3000 page drawn at 500×750 from (100, 50): 4 pixels per point.
        let rect = Rect {
            x: 100.0,
            y: 50.0,
            width: 500.0,
            height: 750.0,
        };
        let region = lens_region((2000, 3000), rect, gpui::point(350.0, 425.0));
        let side = (LENS / LENS_ZOOM * 4.0) as u32;
        assert_eq!((region.width, region.height), (side, side));
        let centre = (region.x + region.width / 2) as i64;
        assert!(
            (centre - 1000).abs() <= 1,
            "centred on the pointer: {centre}"
        );
        // At the corner it stays inside the page.
        let corner = lens_region((2000, 3000), rect, gpui::point(101.0, 51.0));
        assert_eq!((corner.x, corner.y), (0, 0));
    }
}
