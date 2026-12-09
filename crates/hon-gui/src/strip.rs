//! Layout of a long-strip chapter: where each page sits, which pages are near the viewport
//! (and so worth keeping decoded), and which page the reader is on. No GUI types, so it can
//! be tested on its own.

use std::ops::Range;

/// Height-to-width ratio assumed for a page until its real size is known.
pub const ASSUMED_RATIO: f32 = 1.42;
/// Space under the last page for the chapter's end controls.
pub const FOOTER_H: f32 = 260.0;

pub struct Strip {
    /// Each page's (width, height) in pixels, once known.
    sizes: Vec<Option<(u32, u32)>>,
    /// Display width of a page in logical pixels.
    width: f32,
    /// Space under each page but the last.
    gap: f32,
}

impl Strip {
    pub fn new(pages: usize, width: f32) -> Strip {
        Strip {
            sizes: vec![None; pages],
            width,
            gap: 0.0,
        }
    }

    pub fn len(&self) -> usize {
        self.sizes.len()
    }

    pub fn width(&self) -> f32 {
        self.width
    }

    #[allow(dead_code, reason = "phase B draws the screens that use these")]
    pub fn gap(&self) -> f32 {
        self.gap
    }

    /// A page's size in pixels, once known.
    pub fn size(&self, page: usize) -> Option<(u32, u32)> {
        self.sizes.get(page).copied().flatten()
    }

    /// Whether a page is wider than tall, as a two-page spread printed as one image is.
    pub fn wide(&self, page: usize) -> bool {
        self.size(page).is_some_and(|(w, h)| w > h)
    }

    /// Pages grouped for showing two at a time: the first page and wide pages alone, the
    /// rest in pairs.
    pub fn spreads(&self) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.len() {
            let pair = i > 0 && i + 1 < self.len() && !self.wide(i) && !self.wide(i + 1);
            let end = if pair { i + 2 } else { i + 1 };
            out.push(i..end);
            i = end;
        }
        out
    }

    pub fn height(&self, page: usize) -> f32 {
        match self.sizes[page] {
            Some((w, h)) if w > 0 => self.width * h as f32 / w as f32,
            _ => self.width * ASSUMED_RATIO,
        }
    }

    /// Top of `page`, or the end of the pages when `page == len()`.
    pub fn top(&self, page: usize) -> f32 {
        let heights: f32 = (0..page).map(|p| self.height(p)).sum();
        heights + self.gap * page.min(self.len().saturating_sub(1)) as f32
    }

    /// Records a page's real size. Returns how far the content under it moved, which the
    /// caller scrolls by when the page is above `offset` so what's on screen stays put.
    pub fn set_size(&mut self, page: usize, size: (u32, u32), offset: f32) -> f32 {
        let before = self.height(page);
        let above = self.top(page) + before <= offset;
        self.sizes[page] = Some(size);
        if above {
            self.height(page) - before
        } else {
            0.0
        }
    }

    /// Changes the page width. Returns the offset that keeps the same spot of the same page
    /// at the top of the viewport.
    pub fn set_width(&mut self, width: f32, offset: f32) -> f32 {
        self.relayout(offset, |s| s.width = width.max(100.0))
    }

    /// Changes the space between pages, keeping the same spot in view like `set_width`.
    pub fn set_gap(&mut self, gap: f32, offset: f32) -> f32 {
        self.relayout(offset, |s| s.gap = gap.max(0.0))
    }

    fn relayout(&mut self, offset: f32, change: impl FnOnce(&mut Strip)) -> f32 {
        if self.len() == 0 {
            change(self);
            return 0.0;
        }
        let page = self.page_at(offset);
        let into = ((offset - self.top(page)) / self.height(page)).clamp(0.0, 1.0);
        change(self);
        self.top(page) + into * self.height(page)
    }

    /// The page under `y`, clamped to the last one. A gap belongs to the page above it.
    pub fn page_at(&self, y: f32) -> usize {
        let mut bottom = 0.0;
        for p in 0..self.len() {
            bottom += self.height(p) + self.gap;
            if y < bottom {
                return p;
            }
        }
        self.len().saturating_sub(1)
    }

    /// The page being read: the one a third of the way down the viewport.
    pub fn current(&self, offset: f32, viewport_h: f32) -> usize {
        self.page_at(offset + viewport_h / 3.0)
    }

    /// Pages within half a screen above the viewport and a screen and a half below it.
    pub fn window(&self, offset: f32, viewport_h: f32) -> Range<usize> {
        self.range(offset - 0.5 * viewport_h, offset + 2.5 * viewport_h)
    }

    /// The pages reaching into `from..=to`, which may run past either end; none when the
    /// span misses them all, as it does for a chapter far above or below in the strip.
    pub fn range(&self, from: f32, to: f32) -> Range<usize> {
        let mut found: Option<Range<usize>> = None;
        let mut top = 0.0;
        for p in 0..self.len() {
            if top > to {
                break;
            }
            let bottom = top + self.height(p) + self.gap;
            if bottom > from {
                found = Some(found.map_or(p, |r| r.start)..p + 1);
            }
            top = bottom;
        }
        found.unwrap_or(0..0)
    }

    /// Whether the bottom of the last page is on screen.
    pub fn at_end(&self, offset: f32, viewport_h: f32) -> bool {
        self.len() > 0 && offset + viewport_h >= self.top(self.len()) - 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(sizes: &[(u32, u32)]) -> Strip {
        let mut s = Strip::new(sizes.len(), 800.0);
        for (i, &size) in sizes.iter().enumerate() {
            s.set_size(i, size, 0.0);
        }
        s
    }

    #[test]
    fn unknown_pages_take_the_assumed_ratio() {
        let s = Strip::new(3, 1000.0);
        assert_eq!(s.height(1), 1420.0);
        assert_eq!(s.top(2), 2840.0);
        assert_eq!(s.top(3), 3.0 * 1420.0);
    }

    #[test]
    fn heights_follow_the_page_size() {
        let s = strip(&[(1000, 1500), (500, 2000)]);
        assert_eq!(s.height(0), 1200.0);
        assert_eq!(s.height(1), 3200.0);
        assert_eq!(s.top(1), 1200.0);
    }

    #[test]
    fn page_at_and_current() {
        let s = strip(&[(800, 1000); 4]);
        assert_eq!(s.page_at(0.0), 0);
        assert_eq!(s.page_at(999.0), 0);
        assert_eq!(s.page_at(1000.0), 1);
        assert_eq!(s.page_at(1e9), 3);
        // A third of an 900 px viewport down from 800 lands on page 1.
        assert_eq!(s.current(800.0, 900.0), 1);
    }

    #[test]
    fn gaps_sit_between_pages_and_belong_to_the_page_above() {
        let mut s = strip(&[(800, 1000); 3]);
        s.set_gap(20.0, 0.0);
        assert_eq!(s.top(1), 1020.0);
        assert_eq!(s.top(2), 2040.0);
        assert_eq!(s.top(3), 3040.0, "no gap after the last page");
        assert_eq!(s.page_at(1010.0), 0, "in the gap under page 0");
        assert_eq!(s.page_at(1020.0), 1);
    }

    #[test]
    fn changing_the_gap_keeps_the_same_spot_in_view() {
        let mut s = strip(&[(800, 1000); 3]);
        let offset = s.set_gap(40.0, 2500.0);
        assert_eq!(offset, 2080.0 + 500.0);
        assert_eq!(s.page_at(offset), 2);
    }

    #[test]
    fn a_page_above_the_viewport_growing_asks_for_a_scroll() {
        let mut s = Strip::new(3, 800.0);
        // Page 0 ends at 1136; the reader is on page 1.
        let delta = s.set_size(0, (800, 2000), 1500.0);
        assert_eq!(delta, 2000.0 - 800.0 * ASSUMED_RATIO);
        // A page on screen changing size doesn't move the viewport.
        assert_eq!(s.set_size(2, (800, 400), 1500.0), 0.0);
    }

    #[test]
    fn window_covers_half_a_screen_above_and_one_and_a_half_below() {
        let s = strip(&[(800, 1000); 10]);
        assert_eq!(s.window(0.0, 1000.0), 0..3);
        assert_eq!(s.window(5000.0, 1000.0), 4..8);
        assert_eq!(s.window(9000.0, 1000.0), 8..10);
        assert_eq!(Strip::new(0, 800.0).window(0.0, 1000.0), 0..0);
    }

    #[test]
    fn range_is_empty_when_the_span_misses_every_page() {
        let s = strip(&[(800, 1000); 3]);
        assert_eq!(s.range(-5000.0, -100.0), 0..0, "all above the first page");
        assert_eq!(s.range(3000.0, 9000.0), 0..0, "all below the last page");
        assert_eq!(s.range(-100.0, 0.0), 0..1);
        assert_eq!(s.range(2999.0, 9000.0), 2..3);
    }

    #[test]
    fn at_end_once_the_last_page_bottom_shows() {
        let s = strip(&[(800, 1000); 3]);
        assert!(!s.at_end(1000.0, 1000.0));
        assert!(s.at_end(2000.0, 1000.0));
        assert!(!Strip::new(0, 800.0).at_end(0.0, 100.0));
    }

    #[test]
    fn spreads_pair_pages_after_the_first_and_keep_wide_ones_alone() {
        let s = strip(&[
            (800, 1200),
            (800, 1200),
            (800, 1200),
            (1600, 1200),
            (800, 1200),
            (800, 1200),
            (800, 1200),
        ]);
        assert_eq!(s.spreads(), [0..1, 1..3, 3..4, 4..6, 6..7]);
        assert!(Strip::new(0, 800.0).spreads().is_empty());
    }

    #[test]
    fn resizing_keeps_the_same_spot_in_view() {
        let mut s = strip(&[(800, 1000); 3]);
        // Halfway down page 1.
        let offset = s.set_width(400.0, 1500.0);
        assert_eq!(offset, 750.0);
        assert_eq!(s.page_at(offset), 1);
    }
}
