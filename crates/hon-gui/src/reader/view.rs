//! What the reader draws: the bars, the pages (strip, pages, zoomed or between chapters),
//! the overlays over them, and the side panels.
//!
//! The view is rebuilt after every message, scrolling included, so it stays light: the strip
//! builds only the pages in [`Strip::window`](crate::strip::Strip::window) and stands empty
//! space of their height in for the rest, and the thumbnails are a virtual list.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AvailableSpace, Bounds, Corners, Div, Element, ElementId, GlobalElementId,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton, ObjectFit,
    ParentElement, Pixels, RenderOnce, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, canvas, div, point, px, relative, size,
};

use super::zones::{Action, action};
use super::{
    BAR_H, BOTTOM_H, ChapterRef, Edge, LENS, LENS_ZOOM, Load, Msg, PAGE_ID, PANEL_W, Reader,
    STRIP_ID, Section, Setting, Side, THUMB_W, THUMBS_W,
};
use crate::Message;
use crate::settings::{Backdrop, Fit, Magnifier, Mode, Zones};
use crate::strip::{ASSUMED_RATIO, FOOTER_H};
use crate::theme::{self, Color, alpha, colors, icon};
use crate::ui::{self, Handler, Picture, ValueHandler};

/// Where the bar's content starts: clear of the window buttons on macOS.
pub const LIGHTS: f32 = if cfg!(target_os = "macos") {
    84.0
} else {
    12.0
};
/// Space around a page in page mode.
const MARGIN: f32 = 12.0;
const GREY: Color = Color::hex(0x3a3a40);
const WARM: Color = Color::hex(0xff8a2a);
/// A thumbnail's frame: every row of the list is the same height, so it can be virtual.
const THUMB_H: f32 = THUMB_W * ASSUMED_RATIO;
const THUMB_ROW: f32 = THUMB_H + 42.0;

thread_local! {
    /// Where the pages were last drawn, in window coordinates: pointer positions are taken
    /// relative to it.
    static STAGE: Cell<Bounds<Pixels>> = Cell::new(Bounds::default());
}

/// The pages' area as last drawn, when it has been.
fn stage_bounds() -> Option<Bounds<Pixels>> {
    let b = STAGE.get();
    (f32::from(b.size.width) > 0.0).then_some(b)
}

/// A window position as a point on the pages' area.
fn on_stage(p: gpui::Point<Pixels>) -> gpui::Point<f32> {
    let origin = STAGE.get().origin;
    gpui::point(f32::from(p.x - origin.x), f32::from(p.y - origin.y))
}

impl Reader {
    /// The reader in tab `tab`. Its messages go out as `Message::Reader(tab, msg)`; see
    /// [`send`].
    pub fn view(&self, tab: u64) -> AnyElement {
        let mut middle = div().flex().flex_row().flex_1().min_h_0().w_full();
        if self.settings.thumbnails && self.ready() {
            middle = middle.child(self.side_panel(tab));
        }
        middle = middle.child(self.stage(tab));
        if self.panel {
            middle = middle.child(self.settings_panel(tab));
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(self.bars, |d| d.child(self.bar(tab)))
            .child(self.progress_line())
            .child(middle)
            .when(self.bars, |d| d.child(self.bottom(tab)))
            .into_any_element()
    }

    /// The area the pages are drawn in, as last measured, or as the window's size says.
    fn stage_size(&self) -> (f32, f32) {
        match stage_bounds() {
            Some(b) => (f32::from(b.size.width), f32::from(b.size.height)),
            None => self.body(),
        }
    }

    /// The pages, what's drawn over them, and the mouse handling for both.
    fn stage(&self, tab: u64) -> Stateful<Div> {
        let backdrop = match self.settings.backdrop {
            Backdrop::Ink => colors().bg,
            Backdrop::Black => Color::BLACK,
            Backdrop::Gray => GREY,
            Backdrop::Paper => colors().paper,
        };
        let content: AnyElement = match &self.sec.load {
            Load::Listing => {
                centered(ui::text("Loading pages", 14., theme::BODY).text_color(colors().muted))
            }
            Load::Failed(e) => centered(
                column(12.)
                    .max_w(px(560.))
                    .items_center()
                    .child(ui::text(
                        "This chapter's pages didn't load",
                        22.,
                        theme::HEAVY,
                    ))
                    .child(ui::text(e.clone(), 13., theme::BODY).text_color(colors().muted))
                    .child(
                        ui::button("reader-retry", theme::primary, Some(send(tab, Msg::Retry)))
                            .px(px(22.))
                            .py(px(10.))
                            .child(ui::text("Try again", 14., theme::BOLD)),
                    ),
            ),
            Load::Ready => match self.mode() {
                Mode::Strip => self.strip_view(tab),
                Mode::Pages => self.page_view(tab),
            },
        };
        // The pointer matters between clicks only for the magnifying glass; a press says
        // where it is anyway.
        let magnifier = self.magnifier;
        let mut stage = div()
            .id("reader-stage")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(backdrop)
            .on_mouse_move(move |e, window, cx| {
                if magnifier {
                    send(tab, Msg::Pointer(on_stage(e.position)))(window, cx);
                }
            })
            .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                if window.default_prevented() {
                    return;
                }
                send(tab, Msg::Pointer(on_stage(e.position)))(window, cx);
                send(tab, Msg::Click)(window, cx);
                if e.click_count == 2 {
                    send(tab, Msg::DoubleClick)(window, cx);
                }
            })
            .child(
                canvas(|bounds, _, _| STAGE.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(content);
        let cover = |c: Color| div().absolute().top_0().left_0().size_full().bg(c);
        if self.settings.brightness < 0.99 {
            stage = stage.child(cover(alpha(Color::BLACK, 1.0 - self.settings.brightness)));
        }
        if self.settings.warmth > 0.01 {
            stage = stage.child(cover(alpha(WARM, self.settings.warmth * 0.28)));
        }
        if let Some(lens) = self.lens() {
            stage = stage.child(lens);
        }
        if let Some(label) = self
            .counter()
            .filter(|_| !self.bars && self.settings.page_number)
        {
            stage = stage.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_end()
                    .justify_center()
                    .p(px(16.))
                    .child(floating(label)),
            );
        }
        if self.zoomed {
            stage = stage.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .flex()
                    .justify_center()
                    .p(px(14.))
                    .child(floating(
                        "Scroll to zoom, drag to move. Z or Esc to leave.".into(),
                    )),
            );
        }
        stage
    }

    /// "5 of 25", or "4–5 of 25" for two pages; `None` before the pages are listed.
    fn counter(&self) -> Option<String> {
        if !self.ready() {
            return None;
        }
        let total = self.sec.slots.len();
        let current = self.current.unwrap_or(0);
        if self.mode() == Mode::Pages {
            let spread = self.spread_of(current);
            if spread.len() > 1 {
                return Some(format!("{}–{} of {total}", spread.start + 1, spread.end));
            }
        }
        Some(format!("{} of {total}", current + 1))
    }

    /// Every chapter in the strip, each after the break between it and the one before, and
    /// under the last the card for the end of it. Only pages near the view are drawn; the
    /// rest are space of their height.
    fn strip_view(&self, tab: u64) -> AnyElement {
        let h = self.body().1;
        let mut pages = div().flex().flex_col().items_center().w_full();
        let laid_out = self.laid_out();
        for (n, &(s, top)) in laid_out.iter().enumerate() {
            let lead = self.lead(s.index);
            if lead > 0.0 {
                // At the top, the chapter before isn't in the strip yet.
                let way = (n == 0).then(|| self.way_back(tab, s.index - 1)).flatten();
                pages = pages.child(
                    div()
                        .flex_none()
                        .w_full()
                        .h(px(lead))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(self.boundary(s.index - 1, way)),
                );
            }
            let strip = &s.strip;
            let window = strip.window(self.offset - top, h);
            if window.is_empty() {
                pages = pages.child(space(s.height()));
                continue;
            }
            pages = pages.child(space(strip.top(window.start)));
            for i in window.clone() {
                let frame = frame(strip.width(), strip.height(i)).child(page_art(s, i));
                let marked = self.bookmarked(s.index, i);
                pages = pages.child(frame.when(marked, |f| f.child(ribbon())));
                if i + 1 < strip.len() && strip.gap() > 0.0 {
                    pages = pages.child(space(strip.gap()));
                }
            }
            pages = pages.child(space((s.height() - strip.top(window.end)).max(0.0)));
        }
        // The strip is where the reader has it. A wheel turn reports before the next frame
        // is drawn, so this only moves it for a scroll that didn't come from the strip.
        if (ui::scroll::offset(STRIP_ID).1 - self.offset).abs() > 0.5 {
            ui::scroll::handle(STRIP_ID).set_offset(point(px(0.), px(-self.offset)));
        }
        let last = laid_out.last().map_or(self.sec.index, |(s, _)| s.index);
        pages = pages.child(
            div()
                .flex_none()
                .w_full()
                .h(px(FOOTER_H))
                .pt(px(40.))
                .flex()
                .justify_center()
                .child(self.boundary(last, self.way_on(tab, last))),
        );
        ui::scrollable(STRIP_ID, pages)
            .on_scroll(send_with(tab, Msg::Scrolled))
            .size_full()
            .into_any_element()
    }

    /// The pages on screen in page mode, as (page, left-to-right order).
    fn shown(&self) -> Vec<usize> {
        let spread = self.spread_of(self.page);
        let mut pages: Vec<usize> = spread.collect();
        // Facing pages meet in the middle; right to left puts the first on the right.
        if self.right_to_left() {
            pages.reverse();
        }
        pages
    }

    /// A page's size in pixels as shown: the decoded picture's once decoded (turned with
    /// the page), else the header's, else a guess from the usual page shape.
    fn pixels(&self, i: usize) -> (f32, f32) {
        if let Some((w, h)) = self.sec.slots.get(i).and_then(|s| s.image.as_ref()?.size()) {
            return (w as f32, h as f32);
        }
        let (w, h) = match self.sec.strip.size(i) {
            Some((w, h)) => (w as f32, h as f32),
            None => (1000.0, 1000.0 * ASSUMED_RATIO),
        };
        if self.turns() % 2 == 1 {
            (h, w)
        } else {
            (w, h)
        }
    }

    fn page_view(&self, tab: u64) -> AnyElement {
        if let Some(edge) = self.transition {
            return centered(self.transition_card(tab, edge));
        }
        let shown = self.shown();
        if self.zoomed {
            let i = self.page_under_pointer().unwrap_or(self.page);
            if let Some(picture) = self.sec.slots.get(i).and_then(|s| s.image.clone()) {
                return Zoom { page: i, picture }.into_any_element();
            }
        }
        let pages: Vec<(Art, f32)> = shown
            .iter()
            .map(|&i| {
                let (w, h) = self.pixels(i);
                (Art::of(&self.sec, i), w / h)
            })
            .collect();
        match self.settings.fit {
            // Facing pages share one height and meet at the spine, the pair centered. Sized
            // from the space actually there, which the window's size alone doesn't tell.
            Fit::Page => Responsive::new(move |space, _, _| {
                let (aw, ah) = (
                    f32::from(space.width) - 2.0 * MARGIN,
                    f32::from(space.height) - 2.0 * MARGIN,
                );
                let sum: f32 = pages.iter().map(|(_, a)| a).sum();
                let height = ah.min(aw / sum).max(1.0);
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(
                        pages
                            .into_iter()
                            .map(|(art, a)| frame(height * a, height).child(art.element())),
                    )
                    .into_any_element()
            })
            .into_any_element(),
            Fit::Width => {
                let row = div()
                    .w_full()
                    .px(px(MARGIN))
                    .flex()
                    .flex_row()
                    .items_start()
                    .children(pages.into_iter().map(|(art, a)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .aspect_ratio(a)
                            .child(art.element())
                    }));
                ui::scrollable(PAGE_ID, row).size_full().into_any_element()
            }
            Fit::Height | Fit::Original => {
                let fit = self.settings.fit;
                let sizes: Vec<(f32, f32)> = shown.iter().map(|&i| self.pixels(i)).collect();
                Responsive::new(move |space, _, _| {
                    let (bw, bh) = (f32::from(space.width), f32::from(space.height));
                    let height = bh - 2.0 * MARGIN;
                    let sizes: Vec<(f32, f32)> = sizes
                        .iter()
                        .map(|&(w, h)| match fit {
                            Fit::Height => (height * w / h, height),
                            _ => (w, h),
                        })
                        .collect();
                    let content_w: f32 = sizes.iter().map(|s| s.0).sum();
                    let content_h = sizes.iter().map(|s| s.1).fold(0.0, f32::max);
                    // Centered while it fits; scrolled from its corner when it doesn't.
                    let row = div()
                        .flex()
                        .flex_row()
                        .flex_none()
                        .pt(px(((bh - content_h) / 2.0).max(MARGIN)))
                        .pb(px(MARGIN))
                        .pl(px(((bw - content_w) / 2.0).max(MARGIN)))
                        .pr(px(MARGIN))
                        .children(
                            pages
                                .into_iter()
                                .zip(sizes)
                                .map(|((art, _), (w, h))| frame(w, h).child(art.element())),
                        );
                    div()
                        .id(PAGE_ID)
                        .size_full()
                        .flex()
                        .overflow_scroll()
                        .track_scroll(&ui::scroll::handle(PAGE_ID))
                        .child(row)
                        .into_any_element()
                })
                .into_any_element()
            }
        }
    }

    /// Where each page shown in page mode fit to the window is drawn, on the stage.
    fn page_rects(&self) -> Vec<(usize, Rect<f32>)> {
        let (bw, bh) = self.stage_size();
        let (aw, ah) = (bw - 2.0 * MARGIN, bh - 2.0 * MARGIN);
        let shown = self.shown();
        // As `page_view` draws them: one height for all, side by side, centered together.
        let aspects: Vec<f32> = shown
            .iter()
            .map(|&i| {
                let (w, h) = self.pixels(i);
                w / h
            })
            .collect();
        let height = ah.min(aw / aspects.iter().sum::<f32>());
        let total: f32 = aspects.iter().map(|a| a * height).sum();
        let mut x = MARGIN + (aw - total) / 2.0;
        let y = MARGIN + (ah - height) / 2.0;
        shown
            .iter()
            .zip(aspects)
            .map(|(&i, aspect)| {
                let width = aspect * height;
                let rect = Rect {
                    x,
                    y,
                    width,
                    height,
                };
                x += width;
                (i, rect)
            })
            .collect()
    }

    fn page_under_pointer(&self) -> Option<usize> {
        let p = self.pointer?;
        self.page_rects()
            .into_iter()
            .find(|(_, r)| r.contains(p))
            .map(|(i, _)| i)
    }

    /// The magnifying glass: a circle over the pointer showing the page under it enlarged.
    fn lens(&self) -> Option<AnyElement> {
        let p = self.pointer?;
        if !self.magnifier || !self.ready() || self.zoomed || self.transition.is_some() {
            return None;
        }
        let (section, i, rect) = match self.mode() {
            Mode::Strip => {
                let (bw, _) = self.stage_size();
                let y = self.offset + p.y;
                let (s, top) = self
                    .laid_out()
                    .into_iter()
                    .rev()
                    .find(|&(_, top)| top <= y)?;
                let width = s.strip.width();
                let i = s.strip.page_at(y - top);
                let rect = Rect {
                    x: (bw - width) / 2.0,
                    y: top + s.strip.top(i) - self.offset,
                    width,
                    height: s.strip.height(i),
                };
                (s, i, rect)
            }
            Mode::Pages if self.settings.fit == Fit::Page && self.rotation == 0 => {
                let (i, rect) = self.page_rects().into_iter().find(|(_, r)| r.contains(p))?;
                (&self.sec, i, rect)
            }
            Mode::Pages => return None,
        };
        if !rect.contains(p) {
            return None;
        }
        let picture = section.slots.get(i)?.image.clone()?;
        let (iw, ih) = picture.size()?;
        let crop = lens_region((iw, ih), rect, p);
        // The whole page, scaled so the cropped part fills the glass.
        let (sx, sy) = (
            LENS / crop.width.max(1) as f32,
            LENS / crop.height.max(1) as f32,
        );
        let at = point(px(-(crop.x as f32) * sx), px(-(crop.y as f32) * sy));
        let whole = size(px(iw as f32 * sx), px(ih as f32 * sy));
        let glass = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let image = Bounds {
                    origin: bounds.origin + at,
                    size: whole,
                };
                let round = Corners::all(px(LENS / 2.0));
                ui::image::paint_part(&picture, bounds, round, window, cx, |_| image);
            },
        )
        .w(px(LENS))
        .h(px(LENS));
        Some(
            theme::lens(self.accent)
                .on(div())
                .absolute()
                .left(px((p.x - LENS / 2.0).max(0.0)))
                .top(px((p.y - LENS / 2.0).max(0.0)))
                .p(px(3.))
                .child(glass)
                .into_any_element(),
        )
    }

    /// The screen between chapters in page mode.
    fn transition_card(&self, tab: u64, edge: Edge) -> Div {
        match edge {
            Edge::End => {
                let way = self.next().map(|i| {
                    read_button(
                        ("read-next", i),
                        &self.chapters[i],
                        send(tab, Msg::Chapter(i)),
                    )
                });
                self.boundary(self.sec.index, way)
            }
            Edge::Start => self.start_card(tab),
        }
    }

    /// The way on under the last chapter in the strip: the button to the next chapter,
    /// or with continuous reading on, how it's coming along below.
    fn way_on(&self, tab: u64, after: usize) -> Option<AnyElement> {
        let next = after + 1;
        let chapter = self.chapters.get(next)?;
        let open = send(tab, Msg::Chapter(next));
        if !self.continuous() {
            return Some(read_button(("read-next", next), chapter, open));
        }
        match self.below.as_ref().map(|s| &s.load) {
            Some(Load::Listing) => Some(status(format!("Loading chapter {}", chapter.number))),
            Some(Load::Failed(e)) => Some(failed(("read-next", next), chapter, e, open)),
            _ => Some(read_button(("read-next", next), chapter, open)),
        }
    }

    /// Over the first chapter in a continuous strip: how the one before is coming along,
    /// once scrolled up to.
    fn way_back(&self, tab: u64, before: usize) -> Option<AnyElement> {
        let chapter = &self.chapters[before];
        match self.above.as_ref().map(|s| &s.load) {
            Some(Load::Listing) => Some(status(format!("Loading chapter {}", chapter.number))),
            Some(Load::Failed(e)) => Some(failed(
                ("read-back", before),
                chapter,
                e,
                send(tab, Msg::ChapterFromEnd(before)),
            )),
            _ => None,
        }
    }

    /// Between a chapter and the next: the one finished, the one next and whether chapters
    /// in between are missing, then `way` (the way on, or how it's loading).
    fn boundary(&self, finished: usize, way: Option<AnyElement>) -> Div {
        let current = &self.chapters[finished];
        let mut col = column(18.)
            .w_full()
            .max_w(px(440.))
            .child(chapter_line("Finished", current));
        match self.chapters.get(finished + 1) {
            Some(next) => {
                col = col.child(rule()).child(chapter_line("Next", next));
                if let Some(missing) = missing(current, next) {
                    let words = if missing == 1 {
                        "1 chapter in between isn't on this source".to_string()
                    } else {
                        format!("{missing} chapters in between aren't on this source")
                    };
                    col = col.child(
                        div().flex().child(
                            theme::badge(colors().danger, false)
                                .on(div())
                                .px(px(10.))
                                .py(px(5.))
                                .child(ui::text(words, 12., theme::SEMI)),
                        ),
                    );
                }
                if let Some(way) = way {
                    col = col.child(div().flex().child(way));
                }
            }
            None => {
                col = col.child(
                    ui::text(
                        format!(
                            "That's the newest chapter on {} for now.",
                            self.source_id.name()
                        ),
                        14.,
                        theme::BODY,
                    )
                    .text_color(colors().muted),
                );
            }
        }
        col
    }

    /// Before the first page in page mode: the chapter before, and the way back to it.
    fn start_card(&self, tab: u64) -> Div {
        let current = self.chapter();
        let mut col = column(18.).w_full().max_w(px(440.));
        match self.previous() {
            Some(i) => {
                let previous = &self.chapters[i];
                col = col.child(chapter_line("Previous", previous)).child(
                    div().flex().child(
                        ui::button(
                            ("read-back", i),
                            theme::secondary,
                            Some(send(tab, Msg::ChapterFromEnd(i))),
                        )
                        .px(px(24.))
                        .py(px(12.))
                        .child(ui::text(
                            format!("Read chapter {}", previous.number),
                            15.,
                            theme::BOLD,
                        )),
                    ),
                );
            }
            None => {
                col = col.child(
                    ui::text(
                        format!("This is the first chapter on {}.", self.source_id.name()),
                        14.,
                        theme::BODY,
                    )
                    .text_color(colors().muted),
                );
            }
        }
        col.child(rule()).child(chapter_line("Current", current))
    }

    fn bar(&self, tab: u64) -> Div {
        let labels: Vec<SharedString> = self.choices.iter().map(|c| c.label.clone()).collect();
        // As wide as the longest chapter's name, as iced's pick list was.
        let longest = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
        let choices = self.choices.clone();
        let chapter = ui::dropdown(
            "reader-chapter",
            labels,
            Some(self.sec.index),
            "Chapter",
            Rc::new(move |i: usize, window: &mut Window, cx: &mut gpui::App| {
                if let Some(choice) = choices.get(i) {
                    send(tab, Msg::PickChapter(choice.clone()))(window, cx);
                }
            }),
        )
        .text_size(13.)
        .width((longest as f32 * 7.0 + 60.0).min(480.));
        let mode = self.mode();
        let modes = segments(vec![
            seg(
                "mode-strip",
                icon::SCROLL,
                "Long strip (M)",
                mode == Mode::Strip,
                send(tab, Msg::Set(Setting::Mode(Mode::Strip))),
            ),
            seg(
                "mode-pages",
                icon::PAGE,
                "Pages (M)",
                mode == Mode::Pages,
                send(tab, Msg::Set(Setting::Mode(Mode::Pages))),
            ),
        ]);
        let marked = self.ready() && self.bookmarked(self.sec.index, self.current_page());
        let mut tools = row(4.)
            .flex_none()
            .child(modes)
            .child(div().w(px(6.)))
            .child(round(
                "bookmark",
                if marked {
                    icon::BOOKMARKED
                } else {
                    icon::BOOKMARK
                },
                if marked {
                    "Remove the bookmark (B)"
                } else {
                    "Bookmark this page (B)"
                },
                marked,
                Some(send(tab, Msg::ToggleBookmark)),
            ))
            .child(round(
                "magnifier",
                icon::MAGNIFIER,
                "Magnifying glass (G)",
                self.magnifier,
                Some(send(tab, Msg::ToggleMagnifier)),
            ));
        if mode == Mode::Pages {
            tools = tools
                .child(round(
                    "zoom",
                    icon::ZOOM,
                    "Zoom (Z)",
                    self.zoomed,
                    Some(send(tab, Msg::ToggleZoom)),
                ))
                .child(round(
                    "rotate",
                    icon::ROTATE,
                    "Rotate (R)",
                    self.rotation != 0,
                    Some(send(tab, Msg::Rotate)),
                ))
                .child(round(
                    "two-pages",
                    icon::COLUMNS,
                    "Two pages side by side (D)",
                    self.settings.two_pages,
                    Some(send(
                        tab,
                        Msg::Set(Setting::TwoPages(!self.settings.two_pages)),
                    )),
                ));
        }
        tools = tools
            .child(round(
                "save",
                icon::SAVE,
                "Save this page (S)",
                false,
                Some(send(tab, Msg::SavePage)),
            ))
            .child(div().w(px(6.)))
            .child(round(
                "thumbnails",
                icon::PANEL,
                "Pages and bookmarks (T)",
                self.settings.thumbnails,
                Some(send(
                    tab,
                    Msg::Set(Setting::Thumbnails(!self.settings.thumbnails)),
                )),
            ))
            .child(round(
                "settings",
                icon::SLIDERS,
                "Reading settings (O)",
                self.panel,
                Some(send(tab, Msg::TogglePanel)),
            ))
            .child(round(
                "fullscreen",
                if self.fullscreen {
                    icon::WINDOWED
                } else {
                    icon::FULLSCREEN
                },
                "Full screen (F)",
                self.fullscreen,
                Some(send(tab, Msg::ToggleFullscreen)),
            ));
        let drag = send(tab, Msg::Drag);
        row(10.)
            .flex_none()
            .w_full()
            .h(px(BAR_H))
            .pl(px(LIGHTS))
            .pr(px(12.))
            .overflow_hidden()
            .bg(colors().deep)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if !window.default_prevented() {
                    drag(window, cx);
                }
            })
            .child(ui::tip(
                ui::button(
                    "reader-back",
                    theme::round_icon(false),
                    Some(send(tab, Msg::Close)),
                )
                .p(px(8.))
                .child(ui::icon(icon::LEFT, 20.)),
                "Back to chapters (Esc)",
            ))
            .child(
                ui::text(self.series.title.clone(), 15., theme::BOLD)
                    .flex_none()
                    .whitespace_nowrap(),
            )
            .child(chapter)
            .child(div().flex_1())
            .child(tools)
    }

    fn progress_line(&self) -> Div {
        let total = self.sec.slots.len().max(1) as f32;
        let done = match self.current {
            Some(p) if !self.sec.slots.is_empty() => (p + 1) as f32,
            _ => 0.0,
        };
        div()
            .flex_none()
            .w_full()
            .h(px(2.))
            .flex()
            .flex_row()
            .child(
                div()
                    .h_full()
                    .w(relative((done / total).min(1.0)))
                    .bg(self.accent),
            )
            .child(div().h_full().flex_1().bg(alpha(colors().text, 0.08)))
    }

    fn bottom(&self, tab: u64) -> Div {
        let total = self.sec.slots.len();
        let current = self.current.unwrap_or(0);
        let seek: AnyElement = if total > 1 {
            ui::slider(
                "reader-seek",
                0.0..=(total - 1) as f32,
                current as f32,
                self.accent,
                send_with(tab, |v: f32| Msg::Seek(v.round() as u16)),
            )
            .into_any_element()
        } else {
            div().into_any_element()
        };
        let autoscrolling = self.autoscrolling();
        row(12.)
            .flex_none()
            .w_full()
            .h(px(BOTTOM_H))
            .px(px(14.))
            .bg(colors().deep)
            .child(round(
                "previous-chapter",
                icon::SKIP_BACK,
                "Previous chapter (P)",
                false,
                self.previous().map(|i| send(tab, Msg::Chapter(i))),
            ))
            .child(
                ui::text(self.counter().unwrap_or_default(), 12., theme::SEMI)
                    .text_color(colors().muted)
                    .w(px(84.))
                    .flex_none()
                    .text_center()
                    .whitespace_nowrap(),
            )
            .child(div().flex_1().min_w_0().child(seek))
            .when(self.mode() == Mode::Strip, |r| {
                r.child(round(
                    "autoscroll",
                    if autoscrolling {
                        icon::PAUSE
                    } else {
                        icon::PLAY
                    },
                    if autoscrolling {
                        "Stop scrolling (A)"
                    } else {
                        "Scroll by itself (A)"
                    },
                    autoscrolling,
                    Some(send(tab, Msg::ToggleAutoScroll)),
                ))
            })
            .child(round(
                "next-chapter",
                icon::SKIP_FORWARD,
                "Next chapter (N)",
                false,
                self.next().map(|i| send(tab, Msg::Chapter(i))),
            ))
    }

    /// The pages as thumbnails, or the series' bookmarks.
    fn side_panel(&self, tab: u64) -> Div {
        let marks = ui::tip(
            ui::button(
                "side-bookmarks",
                theme::segment(self.side == Side::Bookmarks),
                Some(send(tab, Msg::Side(Side::Bookmarks))),
            )
            .px(px(10.))
            .py(px(6.))
            .gap(px(5.))
            .child(ui::icon(icon::BOOKMARK, 13.))
            .child(ui::text(self.bookmarks.len().to_string(), 12., theme::SEMI)),
            "Bookmarks",
        )
        .into_any_element();
        let tabs = segments(vec![
            seg_text(
                "side-pages",
                "Pages",
                self.side == Side::Pages,
                send(tab, Msg::Side(Side::Pages)),
            ),
            marks,
        ]);
        let list = match self.side {
            Side::Pages => self.thumbnails(tab),
            Side::Bookmarks => self.bookmark_list(tab),
        };
        div()
            .flex_none()
            .w(px(THUMBS_W))
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .bg(colors().deep)
            .child(div().flex_none().px(px(8.)).py(px(10.)).child(tabs))
            .child(div().flex_1().min_h_0().w_full().child(list))
    }

    fn thumbnails(&self, tab: u64) -> AnyElement {
        let shown = match self.mode() {
            Mode::Pages => self.spread_of(self.page),
            Mode::Strip => {
                let p = self.current.unwrap_or(0);
                p..p + 1
            }
        };
        let thumbs: Rc<[(Option<Picture>, bool, bool)]> = self
            .sec
            .slots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                (
                    slot.thumb.clone(),
                    self.bookmarked(self.sec.index, i),
                    shown.contains(&i),
                )
            })
            .collect();
        let accent = self.accent;
        ui::rows("reader-thumbs", thumbs.len(), move |i, _, _| {
            let (thumb, marked, on) = &thumbs[i];
            let image = match thumb {
                Some(picture) => ui::picture(picture)
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => theme::fill(colors().surface, 2.0)
                    .on(div())
                    .size_full()
                    .into_any_element(),
            };
            let image = div()
                .relative()
                .flex_none()
                .w(px(THUMB_W))
                .h(px(THUMB_H))
                .child(image)
                .when(*marked, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(4.))
                            .right(px(4.))
                            .child(ui::icon(icon::BOOKMARKED, 13.).text_color(accent)),
                    )
                });
            div()
                .h(px(THUMB_ROW))
                .w_full()
                .flex()
                .justify_center()
                .pt(px(4.))
                .child(
                    ui::button(
                        ("thumb", i),
                        theme::thumb(*on, accent),
                        Some(send(tab, Msg::Seek(i as u16))),
                    )
                    .flex_col()
                    .gap(px(4.))
                    .p(px(4.))
                    .child(image)
                    .child(ui::text(format!("{}", i + 1), 11., theme::BODY)),
                )
                .into_any_element()
        })
        .size_full()
        .into_any_element()
    }

    fn bookmark_list(&self, tab: u64) -> AnyElement {
        if self.bookmarks.is_empty() {
            return div()
                .p(px(14.))
                .child(
                    ui::text(
                        "Press B or the bookmark button to mark a page.",
                        12.,
                        theme::BODY,
                    )
                    .text_color(colors().faint),
                )
                .into_any_element();
        }
        let mut list = column(4.).px(px(8.)).py(px(4.));
        for (n, mark) in self.bookmarks.iter().enumerate() {
            let index = self
                .chapters
                .iter()
                .position(|c| c.number.to_string() == mark.chapter);
            let here = index == Some(self.sec.index) && self.current_page() == mark.page as usize;
            let words = column(1.)
                .min_w_0()
                .child(ui::text(
                    format!("Chapter {}", mark.chapter),
                    13.,
                    theme::BOLD,
                ))
                .child(
                    ui::text(format!("Page {}", mark.page + 1), 12., theme::BODY)
                        .text_color(colors().muted),
                )
                .when(index.is_none(), |w| {
                    w.child(
                        ui::text("Not on this source", 11., theme::BODY).text_color(colors().faint),
                    )
                });
            list = list.child(
                ui::button(
                    ("bookmark", n),
                    theme::nav(here),
                    index.map(|i| send(tab, Msg::Open(i, mark.page))),
                )
                .w_full()
                .px(px(8.))
                .py(px(7.))
                .gap(px(10.))
                .child(ui::icon(icon::BOOKMARKED, 14.).text_color(colors().accent))
                .child(words),
            );
        }
        ui::scrollable("reader-bookmarks", list)
            .size_full()
            .into_any_element()
    }

    fn settings_panel(&self, tab: u64) -> Div {
        let s = &self.settings;
        let choice = |id: &'static str, label: &'static str, on: bool, setting: Setting| {
            seg_text(id, label, on, send(tab, Msg::Set(setting)))
        };
        let mut col = column(18.)
            .px(px(20.))
            .py(px(18.))
            .child(
                row(0.)
                    .child(ui::text("Reading settings", 18., theme::HEAVY).flex_1())
                    .child(ui::tip(
                        ui::button(
                            "panel-close",
                            theme::round_icon(false),
                            Some(send(tab, Msg::TogglePanel)),
                        )
                        .p(px(7.))
                        .child(ui::icon(icon::CLOSE, 16.)),
                        "Close (O)",
                    )),
            )
            .child(labeled(
                "Read this series as",
                segments(vec![
                    choice(
                        "as-strip",
                        "Long strip",
                        s.mode == Mode::Strip,
                        Setting::Mode(Mode::Strip),
                    ),
                    choice(
                        "as-pages",
                        "Pages",
                        s.mode == Mode::Pages,
                        Setting::Mode(Mode::Pages),
                    ),
                ]),
            ));
        match s.mode {
            Mode::Pages => {
                col = col
                    .child(labeled(
                        "Direction",
                        segments(vec![
                            choice(
                                "rtl",
                                "Right to left",
                                s.right_to_left,
                                Setting::RightToLeft(true),
                            ),
                            choice(
                                "ltr",
                                "Left to right",
                                !s.right_to_left,
                                Setting::RightToLeft(false),
                            ),
                        ]),
                    ))
                    .child(labeled(
                        "Two pages side by side",
                        segments(vec![
                            choice("two-off", "Off", !s.two_pages, Setting::TwoPages(false)),
                            choice("two-on", "On", s.two_pages, Setting::TwoPages(true)),
                        ]),
                    ))
                    .child(labeled(
                        "Page size",
                        segments(vec![
                            choice(
                                "fit-page",
                                "Fit",
                                s.fit == Fit::Page,
                                Setting::Fit(Fit::Page),
                            ),
                            choice(
                                "fit-width",
                                "Width",
                                s.fit == Fit::Width,
                                Setting::Fit(Fit::Width),
                            ),
                            choice(
                                "fit-height",
                                "Height",
                                s.fit == Fit::Height,
                                Setting::Fit(Fit::Height),
                            ),
                            choice(
                                "fit-original",
                                "Original",
                                s.fit == Fit::Original,
                                Setting::Fit(Fit::Original),
                            ),
                        ]),
                    ));
            }
            Mode::Strip => {
                col = col
                    .child(labeled(
                        "Space between pages",
                        segments(vec![
                            choice("gaps-off", "None", !s.gaps, Setting::Gaps(false)),
                            choice("gaps-on", "Some", s.gaps, Setting::Gaps(true)),
                        ]),
                    ))
                    .child(slider_row(
                        tab,
                        "Width",
                        format!("{:.0}%", s.zoom * 100.0),
                        0.4..=2.0,
                        s.zoom,
                        0.05,
                        Setting::Zoom,
                    ))
                    .child(slider_row(
                        tab,
                        "Auto-scroll speed",
                        format!("{:.0}", s.scroll_speed),
                        20.0..=800.0,
                        s.scroll_speed,
                        10.0,
                        Setting::Speed,
                    ));
            }
        }
        col = col
            .child(labeled(
                "At the end of a chapter",
                segments(vec![
                    choice(
                        "continuous-on",
                        "Go on to the next",
                        s.continuous,
                        Setting::Continuous(true),
                    ),
                    choice(
                        "continuous-off",
                        "Stop",
                        !s.continuous,
                        Setting::Continuous(false),
                    ),
                ]),
            ))
            .child(heading("Clicking the page"))
            .child(labeled(
                "Layout",
                zone_choices(
                    tab,
                    s.zones,
                    self.zones_mirrored(),
                    s.click_bars,
                    self.accent,
                ),
            ))
            .child(labeled(
                "Swap sides",
                segments(vec![
                    choice(
                        "swap-off",
                        "Off",
                        !s.invert_zones,
                        Setting::InvertZones(false),
                    ),
                    choice("swap-on", "On", s.invert_zones, Setting::InvertZones(true)),
                ]),
            ))
            .child(labeled(
                "Hide and show the bars",
                segments(vec![
                    choice("bars-off", "Off", !s.click_bars, Setting::ClickBars(false)),
                    choice("bars-on", "On", s.click_bars, Setting::ClickBars(true)),
                ]),
            ))
            .child(heading("Magnifying glass"))
            .child(labeled(
                "G shows it",
                segments(vec![
                    choice(
                        "lens-toggle",
                        "Until pressed again",
                        s.magnifier == Magnifier::Toggle,
                        Setting::Magnifier(Magnifier::Toggle),
                    ),
                    choice(
                        "lens-hold",
                        "While held",
                        s.magnifier == Magnifier::Hold,
                        Setting::Magnifier(Magnifier::Hold),
                    ),
                ]),
            ))
            .child(heading("Image"))
            .child(labeled(
                "Crop white or black borders",
                segments(vec![
                    choice("crop-off", "Off", !s.crop, Setting::Crop(false)),
                    choice("crop-on", "On", s.crop, Setting::Crop(true)),
                ]),
            ))
            .child(slider_row(
                tab,
                "Brightness",
                format!("{:.0}%", s.brightness * 100.0),
                0.3..=1.0,
                s.brightness,
                0.01,
                Setting::Brightness,
            ))
            .child(slider_row(
                tab,
                "Warmth",
                format!("{:.0}%", s.warmth * 100.0),
                0.0..=1.0,
                s.warmth,
                0.01,
                Setting::Warmth,
            ))
            .child(slider_row(
                tab,
                "Contrast",
                format!("{:+.0}", s.contrast * 100.0),
                -1.0..=1.0,
                s.contrast,
                0.05,
                Setting::Contrast,
            ))
            .child(labeled(
                "Colour",
                segments(vec![
                    choice(
                        "colour-as-is",
                        "As is",
                        !s.greyscale && !s.invert,
                        Setting::Colour {
                            greyscale: false,
                            invert: false,
                        },
                    ),
                    choice(
                        "colour-grey",
                        "Grey",
                        s.greyscale && !s.invert,
                        Setting::Colour {
                            greyscale: true,
                            invert: false,
                        },
                    ),
                    choice(
                        "colour-inverted",
                        "Inverted",
                        s.invert,
                        Setting::Colour {
                            greyscale: false,
                            invert: true,
                        },
                    ),
                ]),
            ))
            .child(labeled(
                "Background",
                segments(vec![
                    choice(
                        "backdrop-look",
                        "Look",
                        s.backdrop == Backdrop::Ink,
                        Setting::Backdrop(Backdrop::Ink),
                    ),
                    choice(
                        "backdrop-black",
                        "Black",
                        s.backdrop == Backdrop::Black,
                        Setting::Backdrop(Backdrop::Black),
                    ),
                    choice(
                        "backdrop-grey",
                        "Grey",
                        s.backdrop == Backdrop::Gray,
                        Setting::Backdrop(Backdrop::Gray),
                    ),
                    choice(
                        "backdrop-white",
                        "White",
                        s.backdrop == Backdrop::Paper,
                        Setting::Backdrop(Backdrop::Paper),
                    ),
                ]),
            ))
            .child(labeled(
                "Page number while the bars are hidden",
                segments(vec![
                    choice(
                        "number-off",
                        "Off",
                        !s.page_number,
                        Setting::PageNumber(false),
                    ),
                    choice("number-on", "On", s.page_number, Setting::PageNumber(true)),
                ]),
            ));
        div()
            .flex_none()
            .w(px(PANEL_W))
            .h_full()
            .bg(colors().deep)
            .child(ui::scrollable("reader-settings", col).size_full())
    }
}

/// The handler that sends the reader's `msg` for tab `tab` to `update`.
pub fn send(tab: u64, msg: Msg) -> Handler {
    crate::send(Message::Reader(tab, msg))
}

/// The handler that makes the reader's message for tab `tab` of the value it's handed.
fn send_with<T: 'static>(tab: u64, f: impl Fn(T) -> Msg + 'static) -> ValueHandler<T> {
    crate::send_with(move |v| Message::Reader(tab, f(v)))
}

/// What a page shows: its picture, why it didn't load, or its number while it's coming.
/// Owned, so a layout made once the space is known can take it along.
struct Art {
    image: Option<Picture>,
    error: Option<String>,
    index: usize,
}

impl Art {
    fn of(section: &Section, i: usize) -> Art {
        let slot = &section.slots[i];
        Art {
            image: slot.image.clone(),
            error: slot.error.clone(),
            index: i,
        }
    }

    /// The page, filling the frame it's put in.
    fn element(self) -> AnyElement {
        match (self.image, self.error) {
            (Some(picture), _) => ui::picture(&picture)
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            (None, Some(e)) => placeholder(format!("Page {} didn't load: {e}", self.index + 1)),
            (None, None) => placeholder(format!("{}", self.index + 1)),
        }
    }
}

fn page_art(section: &Section, i: usize) -> AnyElement {
    Art::of(section, i).element()
}

/// A box of a page's size, for the page to fill.
fn frame(width: f32, height: f32) -> Div {
    div()
        .relative()
        .flex_none()
        .w(px(width.max(1.0)))
        .h(px(height.max(1.0)))
}

/// Empty space down the strip.
fn space(height: f32) -> Div {
    div().flex_none().w(px(1.)).h(px(height.max(0.0)))
}

/// The mark on a bookmarked page in the strip.
fn ribbon() -> Div {
    div().absolute().top(px(10.)).right(px(10.)).child(
        theme::fill(colors().accent, 6.0)
            .on(div())
            .p(px(7.))
            .child(ui::icon(icon::BOOKMARKED, 16.).text_color(colors().on_accent)),
    )
}

fn placeholder(label: String) -> AnyElement {
    theme::fill(alpha(colors().text, 0.05), 4.0)
        .on(div())
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(12.))
        .child(
            ui::text(label, 18., theme::BOLD)
                .text_color(colors().faint)
                .text_center(),
        )
        .into_any_element()
}

pub fn centered(content: impl IntoElement) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.))
        .child(content)
        .into_any_element()
}

pub fn column(gap: f32) -> Div {
    div().flex().flex_col().gap(px(gap))
}

pub fn row(gap: f32) -> Div {
    div().flex().flex_row().items_center().gap(px(gap))
}

/// A small floating label over the pages.
fn floating(label: String) -> Div {
    theme::floating()
        .on(div())
        .px(px(12.))
        .py(px(5.))
        .child(ui::text(label, 12., theme::SEMI).whitespace_nowrap())
}

/// A chapter's number over "Finished", "Next" and the like, and its title under it.
fn chapter_line(label: &'static str, ch: &ChapterRef) -> Div {
    column(2.)
        .child(ui::text(label, 13., theme::SEMI).text_color(colors().muted))
        .child(ui::text(
            format!("Chapter {}", ch.number),
            30.,
            theme::BLACK,
        ))
        .when_some(
            ch.title.as_deref().map(str::trim).filter(|t| !t.is_empty()),
            |c, title| {
                c.child(ui::text(title.to_string(), 14., theme::BODY).text_color(colors().muted))
            },
        )
}

fn rule() -> Div {
    div()
        .w_full()
        .h(px(1.))
        .flex_none()
        .bg(alpha(colors().text, 0.1))
}

fn read_button(id: impl Into<ElementId>, chapter: &ChapterRef, open: Handler) -> AnyElement {
    ui::button(id, theme::primary, Some(open))
        .px(px(24.))
        .py(px(12.))
        .gap(px(9.))
        .child(ui::icon(icon::PLAY, 15.))
        .child(ui::text(
            format!("Read chapter {}", chapter.number),
            15.,
            theme::BOLD,
        ))
        .into_any_element()
}

fn status(words: String) -> AnyElement {
    ui::text(words, 14., theme::BODY)
        .text_color(colors().muted)
        .into_any_element()
}

/// A chapter above or below that didn't load, and a button to open it on its own, where a
/// failed chapter shows why and can be tried again.
fn failed(
    id: impl Into<ElementId>,
    chapter: &ChapterRef,
    error: &str,
    open: Handler,
) -> AnyElement {
    column(12.)
        .child(status(format!(
            "Chapter {} didn't load: {error}",
            chapter.number
        )))
        .child(div().flex().child(read_button(id, chapter, open)))
        .into_any_element()
}

fn heading(label: &'static str) -> Div {
    ui::text(label, 14., theme::HEAVY).text_color(colors().muted)
}

/// The click layouts as small pages, each part in the color of what a click there does,
/// so they show what they are instead of only naming it. Drawn as the reader would act
/// now, so right-to-left and Swap sides show swapped.
fn zone_choices(tab: u64, current: Zones, mirror: bool, bars: bool, accent: Color) -> Div {
    let c = colors();
    let paint = move |action: Action| match action {
        Action::Forward => accent,
        Action::Back => alpha(accent, 0.38),
        Action::Bars => alpha(c.text, 0.1),
    };
    let mut cards = div().flex().flex_row().gap(px(8.));
    for (n, (zones, name)) in [
        (Zones::Edges, "Sides"),
        (Zones::LShape, "L"),
        (Zones::Kindle, "Kindle"),
        (Zones::Off, "Off"),
    ]
    .into_iter()
    .enumerate()
    {
        // Three across by twelve down: the layouts split across in thirds, and down in
        // thirds or quarters.
        let mut page = div()
            .flex_none()
            .w(px(44.))
            .h(px(60.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(c.surface);
        for r in 0..12 {
            let y = (r as f32 + 0.5) / 12.0;
            let mut line = div().flex_1().flex().flex_row();
            for col in 0..3 {
                let x = (col as f32 + 0.5) / 3.0;
                line = line.child(div().flex_1().bg(paint(action(zones, x, y, mirror))));
            }
            page = page.child(line);
        }
        cards = cards.child(
            ui::button(
                ("zones", n),
                theme::choice(current == zones),
                Some(send(tab, Msg::Set(Setting::Zones(zones)))),
            )
            .flex_1()
            .flex_col()
            .gap(px(6.))
            .px(px(4.))
            .py(px(8.))
            .child(page)
            .child(ui::text(name, 12., theme::SEMI)),
        );
    }
    let key = |tone: Color, what: &'static str| {
        row(6.)
            .child(div().flex_none().size(px(10.)).rounded(px(3.)).bg(tone))
            .child(ui::text(what, 12., theme::BODY).text_color(c.muted))
    };
    column(10.).child(cards).child(
        row(14.)
            .child(key(paint(Action::Forward), "Next"))
            .child(key(paint(Action::Back), "Previous"))
            .child(key(
                paint(Action::Bars),
                if bars { "Shows the bars" } else { "Nothing" },
            )),
    )
}

fn labeled(label: &'static str, control: impl IntoElement) -> Div {
    column(8.)
        .child(ui::text(label, 13., theme::SEMI))
        .child(div().flex().child(control))
}

fn slider_row(
    tab: u64,
    label: &'static str,
    value_label: String,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    setting: fn(f32) -> Setting,
) -> Div {
    column(8.)
        .child(
            row(0.)
                .child(ui::text(label, 13., theme::SEMI).flex_1())
                .child(ui::text(value_label, 12., theme::BODY).text_color(colors().muted)),
        )
        .child(ui::slider(
            ElementId::Name(format!("reader-slider-{label}").into()),
            range,
            value,
            colors().accent,
            send_with(tab, move |v: f32| {
                Msg::Set(setting((v / step).round() * step))
            }),
        ))
}

pub fn segments(children: Vec<AnyElement>) -> Div {
    theme::segments()
        .on(div())
        .flex()
        .flex_row()
        .flex_none()
        .gap(px(2.))
        .p(px(3.))
        .children(children)
}

pub fn seg(id: &'static str, glyph: char, hint: &'static str, on: bool, h: Handler) -> AnyElement {
    ui::tip(
        ui::button(id, theme::segment(on), Some(h))
            .px(px(11.))
            .py(px(7.))
            .child(ui::icon(glyph, 16.)),
        hint,
    )
    .into_any_element()
}

fn seg_text(id: &'static str, label: &'static str, on: bool, h: Handler) -> AnyElement {
    ui::button(id, theme::segment(on), Some(h))
        .px(px(10.))
        .py(px(6.))
        .child(ui::text(label, 12., theme::SEMI).whitespace_nowrap())
        .into_any_element()
}

/// A round icon button with a hint; no handler disables it.
pub fn round(
    id: &'static str,
    glyph: char,
    hint: &'static str,
    on: bool,
    h: Option<Handler>,
) -> Stateful<Div> {
    ui::tip(
        ui::button(id, theme::round_icon(on), h)
            .p(px(9.))
            .child(ui::icon(glyph, 17.)),
        hint,
    )
}

/// An element laid out by what `build` makes of the space it's given, as iced's
/// `responsive` was: built once its own size is known, at the time it's placed.
pub struct Responsive {
    build: Option<Build>,
}

type Build = Box<dyn FnOnce(gpui::Size<Pixels>, &mut Window, &mut gpui::App) -> AnyElement>;

impl Responsive {
    pub fn new(
        build: impl FnOnce(gpui::Size<Pixels>, &mut Window, &mut gpui::App) -> AnyElement + 'static,
    ) -> Responsive {
        Responsive {
            build: Some(Box::new(build)),
        }
    }
}

impl Element for Responsive {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (LayoutId, ()) {
        let style = gpui::Style {
            size: size(relative(1.).into(), relative(1.).into()),
            ..gpui::Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Option<AnyElement> {
        let mut child = (self.build.take()?)(bounds.size, window, cx);
        let space = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::Definite(bounds.size.height),
        );
        child.prepaint_as_root(bounds.origin, space, window, cx);
        Some(child)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        child: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        if let Some(child) = child {
            child.paint(window, cx);
        }
    }
}

/// A page zoomed in: the wheel zooms around the pointer, dragging moves it. Where it's
/// zoomed to is kept per page while it's shown.
#[derive(IntoElement)]
struct Zoom {
    page: usize,
    picture: Picture,
}

#[derive(Clone, Copy)]
struct Zoomed {
    scale: f32,
    /// The picture's top left on the stage; `None` while centered.
    at: Option<(f32, f32)>,
    /// Where a drag started, and where the picture was then.
    drag: Option<(gpui::Point<f32>, (f32, f32))>,
}

/// Keeps a picture `(w, h)` on a stage `(sw, sh)`: centered across a side it fits in, and
/// covering it across one it doesn't.
fn keep_in((x, y): (f32, f32), (w, h): (f32, f32), (sw, sh): (f32, f32)) -> (f32, f32) {
    let along = |at: f32, len: f32, room: f32| {
        if len <= room {
            (room - len) / 2.0
        } else {
            at.clamp(room - len, 0.0)
        }
    };
    (along(x, w, sw), along(y, h, sh))
}

impl RenderOnce for Zoom {
    fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let state = window.use_keyed_state(
            SharedString::from(format!("reader-zoom-{}", self.page)),
            cx,
            |_, _| Zoomed {
                scale: 1.0,
                at: None,
                drag: None,
            },
        );
        let stage = stage_bounds().map_or((800.0, 600.0), |b| {
            (f32::from(b.size.width), f32::from(b.size.height))
        });
        let (iw, ih) = self.picture.size().unwrap_or((1, 1));
        let fit = (stage.0 / iw as f32).min(stage.1 / ih as f32);
        let base = (iw as f32 * fit, ih as f32 * fit);
        let z = *state.read(cx);
        let shown = (base.0 * z.scale, base.1 * z.scale);
        let at = keep_in(z.at.unwrap_or((0.0, 0.0)), shown, stage);
        let wheel = {
            let state = state.clone();
            move |e: &gpui::ScrollEvent, _: &mut Window, cx: &mut gpui::App| {
                let dy = f32::from(e.delta.pixel_delta(px(20.)).y);
                if dy == 0.0 {
                    return;
                }
                let q = on_stage(e.position);
                state.update(cx, |z, cx| {
                    let scale = (z.scale * if dy > 0.0 { 1.2 } else { 1.0 / 1.2 }).clamp(1.0, 8.0);
                    let k = scale / z.scale;
                    let x = q.x - (q.x - at.0) * k;
                    let y = q.y - (q.y - at.1) * k;
                    let size = (base.0 * scale, base.1 * scale);
                    z.scale = scale;
                    z.at = Some(keep_in((x, y), size, stage));
                    cx.notify();
                });
                cx.stop_propagation();
            }
        };
        let down = {
            let state = state.clone();
            move |e: &gpui::MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
                let p = on_stage(e.position);
                state.update(cx, |z, _| z.drag = Some((p, at)));
            }
        };
        let moved = {
            let state = state.clone();
            move |e: &gpui::MouseMoveEvent, _: &mut Window, cx: &mut gpui::App| {
                let Some((from, start)) = state.read(cx).drag else {
                    return;
                };
                state.update(cx, |z, cx| {
                    if e.pressed_button != Some(MouseButton::Left) {
                        z.drag = None;
                        return;
                    }
                    let p = on_stage(e.position);
                    let to = (start.0 + p.x - from.x, start.1 + p.y - from.y);
                    z.at = Some(keep_in(to, shown, stage));
                    cx.notify();
                });
            }
        };
        let up = move |_: &gpui::MouseUpEvent, _: &mut Window, cx: &mut gpui::App| {
            state.update(cx, |z, _| z.drag = None);
        };
        div()
            .id("reader-zoom")
            .relative()
            .size_full()
            .overflow_hidden()
            .on_scroll(wheel)
            .on_mouse_down(MouseButton::Left, down)
            .on_mouse_move(moved)
            .on_mouse_up(MouseButton::Left, up)
            .child(
                ui::picture(&self.picture)
                    .absolute()
                    .left(px(at.0))
                    .top(px(at.1))
                    .w(px(shown.0))
                    .h(px(shown.1))
                    .object_fit(ObjectFit::Fill),
            )
    }
}

/// A rectangle, in points or pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect<T> {
    pub x: T,
    pub y: T,
    pub width: T,
    pub height: T,
}

impl Rect<f32> {
    fn contains(&self, p: gpui::Point<f32>) -> bool {
        p.x >= self.x && p.x < self.x + self.width && p.y >= self.y && p.y < self.y + self.height
    }
}

/// How many whole chapters lie between `current` and `next`, when any.
pub(super) fn missing(current: &ChapterRef, next: &ChapterRef) -> Option<u32> {
    let gap = next.number.value().floor() - current.number.value().floor() - 1.0;
    (gap >= 1.0).then_some(gap as u32)
}

/// The part of a page (`size` in pixels, drawn at `rect`) the magnifier shows around `p`.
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

    #[test]
    fn a_zoomed_page_stays_centered_where_it_fits_and_covers_where_it_doesnt() {
        // Narrower than the stage: centered across, however far it was dragged.
        assert_eq!(
            keep_in((500.0, -50.0), (400.0, 1200.0), (800.0, 600.0)),
            (200.0, -50.0)
        );
        // Taller than the stage: never dragged past its own edges.
        assert_eq!(
            keep_in((0.0, 100.0), (400.0, 1200.0), (800.0, 600.0)),
            (200.0, 0.0)
        );
        assert_eq!(
            keep_in((0.0, -900.0), (400.0, 1200.0), (800.0, 600.0)),
            (200.0, -600.0)
        );
    }
}
