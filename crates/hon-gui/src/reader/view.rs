//! What the reader draws: the bars, the pages (strip, pages, zoomed or between chapters),
//! the overlays over them, and the side panels.

use std::f32::consts::FRAC_PI_2;
use std::time::Duration;

use iced::widget::image::{self as picture, FilterMethod};
use iced::widget::{
    Column, Row, button, center, column, container, mouse_area, pick_list, responsive, row,
    scrollable, slider, space, stack, text, tooltip,
};
use iced::{
    Alignment, Color, ContentFit, Element, Length, Padding, Point, Radians, Rectangle, Rotation,
    color,
};

use super::zones::{Action, action};
use super::{
    BAR_H, BOTTOM_H, ChapterRef, Edge, LENS, LENS_ZOOM, Load, Msg, PAGE_ID, PANEL_W, Reader,
    STRIP_ID, Section, Setting, Side, THUMB_W, THUMBS_W,
};
use crate::settings::{Backdrop, Fit, Magnifier, Mode, Zones};
use crate::strip::{ASSUMED_RATIO, FOOTER_H};
use crate::theme::{self, colors, icon};

/// Where the bar's content starts: clear of the window buttons on macOS.
const LIGHTS: f32 = if cfg!(target_os = "macos") {
    84.0
} else {
    12.0
};
/// Space around a page in page mode.
const MARGIN: f32 = 12.0;
const GREY: Color = color!(0x3a3a40);
const WARM: Color = color!(0xff8a2a);

impl Reader {
    pub fn view(&self) -> Element<'_, Msg> {
        let mut middle = Row::new().height(Length::Fill);
        if self.settings.thumbnails && self.ready() {
            middle = middle.push(self.side_panel());
        }
        middle = middle.push(self.stage());
        if self.panel {
            middle = middle.push(self.settings_panel());
        }
        // The same four children with the bars hidden, so `middle` keeps its place and
        // iced keeps the strip's scroll position instead of starting it over at the top.
        let (bar, bottom): (Element<'_, Msg>, Element<'_, Msg>) = if self.bars {
            (self.bar(), self.bottom())
        } else {
            (space().into(), space().into())
        };
        column![bar, self.progress_line(), middle, bottom].into()
    }

    /// The pages, what's drawn over them, and the mouse handling for both.
    fn stage(&self) -> Element<'_, Msg> {
        let backdrop = match self.settings.backdrop {
            Backdrop::Ink => theme::colors().bg,
            Backdrop::Black => Color::BLACK,
            Backdrop::Gray => GREY,
            Backdrop::Paper => theme::colors().paper,
        };
        let content: Element<'_, Msg> = match &self.sec.load {
            Load::Listing => center(text("Loading pages").size(14).color(colors().muted)).into(),
            Load::Failed(e) => center(
                column![
                    text("This chapter's pages didn't load")
                        .font(theme::HEAVY)
                        .size(22),
                    text(e.clone()).size(13).color(colors().muted),
                    button(text("Try again").font(theme::BOLD).size(14))
                        .on_press(Msg::Retry)
                        .padding([10, 22])
                        .style(theme::primary),
                ]
                .spacing(12)
                .max_width(560)
                .align_x(Alignment::Center),
            )
            .into(),
            Load::Ready => match self.mode() {
                Mode::Strip => self.strip_view(),
                Mode::Pages => self.page_view(),
            },
        };
        let pages = mouse_area(
            container(content)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(theme::fill(backdrop, 0.0)),
        )
        .on_move(Msg::Pointer)
        .on_press(Msg::Click)
        .on_double_click(Msg::DoubleClick);

        let mut layers: Vec<Element<'_, Msg>> = vec![pages.into()];
        let cover = |c: Color| -> Element<'_, Msg> {
            container(space())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(theme::fill(c, 0.0))
                .into()
        };
        if self.settings.brightness < 0.99 {
            layers.push(cover(theme::alpha(
                Color::BLACK,
                1.0 - self.settings.brightness,
            )));
        }
        if self.settings.warmth > 0.01 {
            layers.push(cover(theme::alpha(WARM, self.settings.warmth * 0.28)));
        }
        if let Some(lens) = self.lens() {
            layers.push(lens);
        }
        if let Some(label) = self
            .counter()
            .filter(|_| !self.bars && self.settings.page_number)
        {
            layers.push(
                container(
                    container(text(label).font(theme::SEMI).size(12))
                        .padding([5, 12])
                        .style(theme::floating),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::End)
                .padding(16)
                .into(),
            );
        }
        if self.zoomed {
            layers.push(
                container(
                    container(
                        text("Scroll to zoom, drag to move. Z or Esc to leave.")
                            .font(theme::SEMI)
                            .size(12),
                    )
                    .padding([6, 14])
                    .style(theme::floating),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .padding(14)
                .into(),
            );
        }
        stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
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
    fn strip_view(&self) -> Element<'_, Msg> {
        let h = self.body().1;
        let mut pages = Column::new().width(Length::Fill).align_x(Alignment::Center);
        let laid_out = self.laid_out();
        for (n, &(s, top)) in laid_out.iter().enumerate() {
            let lead = self.lead(s.index);
            if lead > 0.0 {
                // At the top, the chapter before isn't in the strip yet.
                let way = (n == 0).then(|| self.way_back(s.index - 1)).flatten();
                pages = pages.push(
                    container(self.boundary(s.index - 1, way))
                        .center_x(Length::Fill)
                        .height(lead)
                        .align_y(Alignment::Center)
                        .clip(true),
                );
            }
            let strip = &s.strip;
            let window = strip.window(self.offset - top, h);
            if window.is_empty() {
                pages = pages.push(space().height(s.height()));
                continue;
            }
            pages = pages.push(space().height(strip.top(window.start)));
            for i in window.clone() {
                pages = pages.push(self.page_element(
                    s,
                    i,
                    Length::Fixed(strip.width()),
                    Length::Fixed(strip.height(i)),
                    false,
                ));
                if i + 1 < strip.len() && strip.gap() > 0.0 {
                    pages = pages.push(space().height(strip.gap()));
                }
            }
            pages = pages.push(space().height((s.height() - strip.top(window.end)).max(0.0)));
        }
        let last = laid_out.last().map_or(self.sec.index, |(s, _)| s.index);
        pages = pages.push(
            container(self.boundary(last, self.way_on(last)))
                .center_x(Length::Fill)
                .height(FOOTER_H)
                .padding(Padding::default().top(40.0)),
        );
        scrollable(pages)
            .id(STRIP_ID)
            .on_scroll(Msg::Scrolled)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::scroll)
            .into()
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

    /// A page's size in pixels: the decoded size once decoded, else the header's, else a
    /// guess from the usual page shape.
    fn pixels(&self, i: usize) -> (f32, f32) {
        match self.sec.strip.size(i) {
            Some((w, h)) => (w as f32, h as f32),
            None => (1000.0, 1000.0 * ASSUMED_RATIO),
        }
    }

    fn page_view(&self) -> Element<'_, Msg> {
        if let Some(edge) = self.transition {
            return center(self.transition_card(edge)).into();
        }
        let shown = self.shown();
        if self.zoomed {
            let i = self.page_under_pointer().unwrap_or(self.page);
            if let Some(handle) = self.sec.slots.get(i).and_then(|s| s.image.clone()) {
                return picture::viewer(handle)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .min_scale(1.0)
                    .max_scale(8.0)
                    .scale_step(0.2)
                    .filter_method(FilterMethod::Linear)
                    .into();
            }
        }
        let (bw, bh) = self.body();
        match self.settings.fit {
            // Facing pages share one height and meet at the spine, the pair centered. Sized
            // from the space actually there, which the window's size alone doesn't tell.
            Fit::Page if shown.len() > 1 && self.rotation.is_multiple_of(2) => {
                let aspects: Vec<f32> = shown
                    .iter()
                    .map(|&i| {
                        let (w, h) = self.pixels(i);
                        w / h
                    })
                    .collect();
                responsive(move |size| {
                    let (aw, ah) = (size.width - 2.0 * MARGIN, size.height - 2.0 * MARGIN);
                    let height = ah.min(aw / aspects.iter().sum::<f32>()).max(1.0);
                    let sides = shown.iter().zip(&aspects).map(|(&i, &aspect)| {
                        self.page_element(
                            &self.sec,
                            i,
                            Length::Fixed(height * aspect),
                            Length::Fixed(height),
                            true,
                        )
                    });
                    container(Row::with_children(sides))
                        .center(Length::Fill)
                        .into()
                })
                .into()
            }
            Fit::Page => {
                let half = shown.len() > 1;
                let sides = shown.iter().enumerate().map(|(n, &i)| {
                    let align = match (half, n) {
                        (false, _) => Alignment::Center,
                        (true, 0) => Alignment::End,
                        (true, _) => Alignment::Start,
                    };
                    container(self.page_element(&self.sec, i, Length::Fill, Length::Fill, true))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(align)
                        .into()
                });
                container(Row::with_children(sides))
                    .padding(MARGIN)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
            }
            Fit::Width => {
                let sides = shown
                    .iter()
                    .map(|&i| self.page_element(&self.sec, i, Length::Fill, Length::Shrink, true));
                scrollable(
                    container(Row::with_children(sides).align_y(Alignment::Start))
                        .padding([0.0, MARGIN])
                        .width(Length::Fill),
                )
                .id(PAGE_ID)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(theme::scroll)
                .into()
            }
            Fit::Height | Fit::Original => {
                let height = bh - 2.0 * MARGIN;
                let sizes: Vec<(f32, f32)> = shown
                    .iter()
                    .map(|&i| {
                        let (w, h) = self.pixels(i);
                        match self.settings.fit {
                            Fit::Height => (height * w / h, height),
                            _ => (w, h),
                        }
                    })
                    .collect();
                let content_w: f32 = sizes.iter().map(|s| s.0).sum();
                let content_h = sizes.iter().map(|s| s.1).fold(0.0, f32::max);
                let sides = shown.iter().zip(&sizes).map(|(&i, &(w, h))| {
                    self.page_element(&self.sec, i, Length::Fixed(w), Length::Fixed(h), true)
                });
                // Centered while it fits; scrolled from its corner when it doesn't.
                let pad = Padding {
                    top: ((bh - content_h) / 2.0).max(MARGIN),
                    bottom: MARGIN,
                    left: ((bw - content_w) / 2.0).max(MARGIN),
                    right: MARGIN,
                };
                scrollable(container(Row::with_children(sides)).padding(pad))
                    .id(PAGE_ID)
                    .direction(scrollable::Direction::Both {
                        vertical: scrollable::Scrollbar::new(),
                        horizontal: scrollable::Scrollbar::new(),
                    })
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(theme::scroll)
                    .into()
            }
        }
    }

    fn page_element<'a>(
        &'a self,
        section: &'a Section,
        i: usize,
        width: Length,
        height: Length,
        turnable: bool,
    ) -> Element<'a, Msg> {
        let slot = &section.slots[i];
        // A placeholder has no size of its own to shrink to.
        let (width, height) = match (slot.image.is_some(), width, height) {
            (false, Length::Shrink, _) | (false, _, Length::Shrink) => (
                Length::Fixed(self.body().0 * 0.6),
                Length::Fixed(self.body().1 - 2.0 * MARGIN),
            ),
            _ => (width, height),
        };
        let marked = self.bookmarked(section.index, i);
        let page: Element<'a, Msg> = match (&slot.image, &slot.error) {
            (Some(handle), _) => {
                let mut image = iced::widget::image(handle.clone())
                    .width(width)
                    .height(height)
                    .content_fit(ContentFit::Contain)
                    .filter_method(FilterMethod::Linear);
                if turnable && self.rotation != 0 {
                    image =
                        image.rotation(Rotation::Solid(Radians(self.rotation as f32 * FRAC_PI_2)));
                }
                image.into()
            }
            (None, Some(e)) => {
                placeholder(format!("Page {} didn't load: {e}", i + 1), width, height)
            }
            (None, None) => placeholder(format!("{}", i + 1), width, height),
        };
        if !marked || self.mode() == Mode::Pages {
            return page;
        }
        // In the strip, a ribbon on bookmarked pages.
        stack![
            page,
            container(
                container(icon(icon::BOOKMARKED, 16.0).color(theme::colors().on_accent))
                    .padding(7)
                    .style(theme::fill(colors().accent, 6.0))
            )
            .width(Length::Fill)
            .align_x(Alignment::End)
            .padding(10)
        ]
        .into()
    }

    /// Where each page shown in page mode fit to the window is drawn, in stage coordinates.
    fn page_rects(&self) -> Vec<(usize, Rectangle)> {
        let (bw, bh) = self.body();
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
                let rect = Rectangle {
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
    fn lens(&self) -> Option<Element<'_, Msg>> {
        let p = self.pointer?;
        if !self.magnifier || !self.ready() || self.zoomed || self.transition.is_some() {
            return None;
        }
        let (section, i, rect) = match self.mode() {
            Mode::Strip => {
                let (bw, _) = self.body();
                let y = self.offset + p.y;
                let (s, top) = self
                    .laid_out()
                    .into_iter()
                    .rev()
                    .find(|&(_, top)| top <= y)?;
                let width = s.strip.width();
                let i = s.strip.page_at(y - top);
                let rect = Rectangle {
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
        let handle = section.slots.get(i)?.image.clone()?;
        let (iw, ih) = section.strip.size(i)?;
        let crop = lens_region((iw, ih), rect, p);
        let glass = container(
            iced::widget::image(handle)
                .crop(crop)
                .width(LENS)
                .height(LENS)
                .content_fit(ContentFit::Fill)
                .border_radius(LENS / 2.0)
                .filter_method(FilterMethod::Linear),
        )
        .padding(3)
        .style(theme::lens(self.accent));
        Some(
            container(glass)
                .padding(Padding {
                    left: (p.x - LENS / 2.0).max(0.0),
                    top: (p.y - LENS / 2.0).max(0.0),
                    ..Padding::ZERO
                })
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
        )
    }

    /// The screen between chapters in page mode.
    fn transition_card(&self, edge: Edge) -> Element<'_, Msg> {
        match edge {
            Edge::End => {
                let way = self
                    .next()
                    .map(|i| read_button(&self.chapters[i], Msg::Chapter(i)));
                self.boundary(self.sec.index, way)
            }
            Edge::Start => self.start_card(),
        }
    }

    /// The way on under the last chapter in the strip: the button to the next chapter,
    /// or with continuous reading on, how it's coming along below.
    fn way_on(&self, after: usize) -> Option<Element<'_, Msg>> {
        let next = after + 1;
        let chapter = self.chapters.get(next)?;
        if !self.continuous() {
            return Some(read_button(chapter, Msg::Chapter(next)));
        }
        match self.below.as_ref().map(|s| &s.load) {
            Some(Load::Listing) => Some(status(format!("Loading chapter {}", chapter.number))),
            Some(Load::Failed(e)) => Some(failed(chapter, e, Msg::Chapter(next))),
            _ => Some(read_button(chapter, Msg::Chapter(next))),
        }
    }

    /// Over the first chapter in a continuous strip: how the one before is coming along,
    /// once scrolled up to.
    fn way_back(&self, before: usize) -> Option<Element<'_, Msg>> {
        let chapter = &self.chapters[before];
        match self.above.as_ref().map(|s| &s.load) {
            Some(Load::Listing) => Some(status(format!("Loading chapter {}", chapter.number))),
            Some(Load::Failed(e)) => Some(failed(chapter, e, Msg::ChapterFromEnd(before))),
            _ => None,
        }
    }

    /// Between a chapter and the next: the one finished, the one next and whether chapters
    /// in between are missing, then `way` (the way on, or how it's loading).
    fn boundary<'a>(&'a self, finished: usize, way: Option<Element<'a, Msg>>) -> Element<'a, Msg> {
        let current = &self.chapters[finished];
        let mut col = Column::new()
            .spacing(18)
            .max_width(440)
            .push(chapter_line("Finished", current));
        match self.chapters.get(finished + 1) {
            Some(next) => {
                col = col.push(rule()).push(chapter_line("Next", next));
                if let Some(missing) = missing(current, next) {
                    let words = if missing == 1 {
                        "1 chapter in between isn't on this source".to_string()
                    } else {
                        format!("{missing} chapters in between aren't on this source")
                    };
                    col = col.push(
                        container(text(words).font(theme::SEMI).size(12))
                            .padding([5, 10])
                            .style(theme::badge(theme::colors().danger, false)),
                    );
                }
                if let Some(way) = way {
                    col = col.push(way);
                }
            }
            None => {
                col = col.push(
                    text(format!(
                        "That's the newest chapter on {} for now.",
                        self.source_id.name()
                    ))
                    .size(14)
                    .color(colors().muted),
                );
            }
        }
        col.into()
    }

    /// Before the first page in page mode: the chapter before, and the way back to it.
    fn start_card(&self) -> Element<'_, Msg> {
        let current = self.chapter();
        let mut col = Column::new().spacing(18).max_width(440);
        match self.previous() {
            Some(i) => {
                let previous = &self.chapters[i];
                col = col.push(chapter_line("Previous", previous)).push(
                    button(
                        text(format!("Read chapter {}", previous.number))
                            .font(theme::BOLD)
                            .size(15),
                    )
                    .on_press(Msg::ChapterFromEnd(i))
                    .padding([12, 24])
                    .style(theme::secondary),
                );
            }
            None => {
                col = col.push(
                    text(format!(
                        "This is the first chapter on {}.",
                        self.source_id.name()
                    ))
                    .size(14)
                    .color(colors().muted),
                );
            }
        }
        col.push(rule())
            .push(chapter_line("Current", current))
            .into()
    }

    fn bar(&self) -> Element<'_, Msg> {
        let chapter = pick_list(
            self.choices.as_slice(),
            self.choices.get(self.sec.index).cloned(),
            Msg::PickChapter,
        )
        .text_size(13)
        .padding([7, 12])
        .style(theme::picker)
        .menu_style(theme::menu);
        let mode = self.mode();
        let modes = segments(vec![
            seg(
                icon::SCROLL,
                "Long strip (M)",
                mode == Mode::Strip,
                Msg::Set(Setting::Mode(Mode::Strip)),
            ),
            seg(
                icon::PAGE,
                "Pages (M)",
                mode == Mode::Pages,
                Msg::Set(Setting::Mode(Mode::Pages)),
            ),
        ]);
        let marked = self.ready() && self.bookmarked(self.sec.index, self.current_page());
        let mut tools = row![
            modes,
            space().width(6),
            round(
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
                Msg::ToggleBookmark,
            ),
            round(
                icon::MAGNIFIER,
                "Magnifying glass (G)",
                self.magnifier,
                Msg::ToggleMagnifier
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        if mode == Mode::Pages {
            tools = tools
                .push(round(icon::ZOOM, "Zoom (Z)", self.zoomed, Msg::ToggleZoom))
                .push(round(
                    icon::ROTATE,
                    "Rotate (R)",
                    self.rotation != 0,
                    Msg::Rotate,
                ))
                .push(round(
                    icon::COLUMNS,
                    "Two pages side by side (D)",
                    self.settings.two_pages,
                    Msg::Set(Setting::TwoPages(!self.settings.two_pages)),
                ));
        }
        tools = tools
            .push(round(
                icon::SAVE,
                "Save this page (S)",
                false,
                Msg::SavePage,
            ))
            .push(space().width(6))
            .push(round(
                icon::PANEL,
                "Pages and bookmarks (T)",
                self.settings.thumbnails,
                Msg::Set(Setting::Thumbnails(!self.settings.thumbnails)),
            ))
            .push(round(
                icon::SLIDERS,
                "Reading settings (O)",
                self.panel,
                Msg::TogglePanel,
            ))
            .push(round(
                if self.fullscreen {
                    icon::WINDOWED
                } else {
                    icon::FULLSCREEN
                },
                "Full screen (F)",
                self.fullscreen,
                Msg::ToggleFullscreen,
            ));
        let bar = row![
            tip(
                button(icon(icon::LEFT, 20.0))
                    .on_press(Msg::Close)
                    .padding(8)
                    .style(theme::round_icon(false)),
                "Back to chapters (Esc)",
            ),
            text(&self.series.title)
                .font(theme::BOLD)
                .size(15)
                .wrapping(text::Wrapping::None),
            chapter,
            space().width(Length::Fill),
            tools,
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .padding(Padding {
            top: 0.0,
            right: 12.0,
            bottom: 0.0,
            left: LIGHTS,
        })
        .height(BAR_H);
        mouse_area(
            container(bar)
                .width(Length::Fill)
                .clip(true)
                .style(theme::fill(theme::colors().deep, 0.0)),
        )
        .on_press(Msg::Drag)
        .into()
    }

    fn progress_line(&self) -> Element<'_, Msg> {
        let total = self.sec.slots.len().max(1) as u16;
        let done = match self.current {
            Some(p) if !self.sec.slots.is_empty() => (p + 1) as u16,
            _ => 0,
        };
        row![
            container(space())
                .width(Length::FillPortion(done))
                .height(2)
                .style(theme::fill(self.accent, 1.0)),
            container(space())
                .width(Length::FillPortion(total - done.min(total)))
                .height(2)
                .style(theme::fill(theme::alpha(colors().text, 0.08), 1.0)),
        ]
        .into()
    }

    fn bottom(&self) -> Element<'_, Msg> {
        let total = self.sec.slots.len();
        let current = self.current.unwrap_or(0);
        let seek: Element<'_, Msg> = if total > 1 {
            slider(0..=(total - 1) as u16, current as u16, Msg::Seek)
                .width(Length::Fill)
                .style(theme::seek(self.accent))
                .into()
        } else {
            space().width(Length::Fill).into()
        };
        let mut bar = row![
            round_maybe(
                icon::SKIP_BACK,
                "Previous chapter (P)",
                self.previous().map(Msg::Chapter)
            ),
            text(self.counter().unwrap_or_default())
                .font(theme::SEMI)
                .size(12)
                .color(colors().muted)
                .width(84)
                .align_x(Alignment::Center),
            seek,
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        if self.mode() == Mode::Strip {
            bar = bar.push(round(
                if self.autoscrolling() {
                    icon::PAUSE
                } else {
                    icon::PLAY
                },
                if self.autoscrolling() {
                    "Stop scrolling (A)"
                } else {
                    "Scroll by itself (A)"
                },
                self.autoscrolling(),
                Msg::ToggleAutoScroll,
            ));
        }
        bar = bar.push(round_maybe(
            icon::SKIP_FORWARD,
            "Next chapter (N)",
            self.next().map(Msg::Chapter),
        ));
        container(bar.padding([0, 14]).height(BOTTOM_H))
            .style(theme::fill(theme::colors().deep, 0.0))
            .into()
    }

    /// The pages as thumbnails, or the series' bookmarks.
    fn side_panel(&self) -> Element<'_, Msg> {
        let marks = button(
            row![
                icon(icon::BOOKMARK, 13.0),
                text(self.bookmarks.len().to_string())
                    .font(theme::SEMI)
                    .size(12)
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .on_press(Msg::Side(Side::Bookmarks))
        .padding([6, 10])
        .style(theme::segment(self.side == Side::Bookmarks));
        let tabs = segments(vec![
            seg_text(
                "Pages".into(),
                self.side == Side::Pages,
                Msg::Side(Side::Pages),
            ),
            tip(marks, "Bookmarks"),
        ]);
        let list: Element<'_, Msg> = match self.side {
            Side::Pages => self.thumbnails(),
            Side::Bookmarks => self.bookmark_list(),
        };
        container(column![container(tabs).padding([10, 8]), list].align_x(Alignment::Center))
            .width(THUMBS_W)
            .height(Length::Fill)
            .style(theme::fill(theme::colors().deep, 0.0))
            .into()
    }

    fn thumbnails(&self) -> Element<'_, Msg> {
        let shown = match self.mode() {
            Mode::Pages => self.spread_of(self.page),
            Mode::Strip => {
                let p = self.current.unwrap_or(0);
                p..p + 1
            }
        };
        let mut list = Column::new()
            .spacing(8)
            .padding([4, 10])
            .align_x(Alignment::Center);
        let strip = &self.sec.strip;
        for (i, slot) in self.sec.slots.iter().enumerate() {
            let height = THUMB_W * strip.height(i) / strip.width();
            let image: Element<'_, Msg> = match &slot.thumb {
                Some(handle) => iced::widget::image(handle.clone())
                    .width(THUMB_W)
                    .height(height)
                    .content_fit(ContentFit::Contain)
                    .into(),
                None => container(space())
                    .width(THUMB_W)
                    .height(height)
                    .style(theme::fill(theme::colors().surface, 2.0))
                    .into(),
            };
            let image: Element<'_, Msg> = if self.bookmarked(self.sec.index, i) {
                stack![
                    image,
                    container(icon(icon::BOOKMARKED, 13.0).color(colors().accent))
                        .width(THUMB_W)
                        .align_x(Alignment::End)
                        .padding(4)
                ]
                .into()
            } else {
                image
            };
            list = list.push(
                button(
                    column![image, text(format!("{}", i + 1)).size(11)]
                        .spacing(4)
                        .align_x(Alignment::Center),
                )
                .on_press(Msg::Seek(i as u16))
                .padding(4)
                .style(theme::thumb(shown.contains(&i), self.accent)),
            );
        }
        scrollable(list)
            .style(theme::scroll)
            .height(Length::Fill)
            .into()
    }

    fn bookmark_list(&self) -> Element<'_, Msg> {
        if self.bookmarks.is_empty() {
            return container(
                text("Press B or the bookmark button to mark a page.")
                    .size(12)
                    .color(colors().faint),
            )
            .padding(14)
            .into();
        }
        let mut list = Column::new().spacing(4).padding([4, 8]);
        for mark in &self.bookmarks {
            let index = self
                .chapters
                .iter()
                .position(|c| c.number.to_string() == mark.chapter);
            let here = index == Some(self.sec.index) && self.current_page() == mark.page as usize;
            let mut words = column![
                text(format!("Chapter {}", mark.chapter))
                    .font(theme::BOLD)
                    .size(13),
                text(format!("Page {}", mark.page + 1))
                    .size(12)
                    .color(colors().muted),
            ]
            .spacing(1);
            if index.is_none() {
                words = words.push(text("Not on this source").size(11).color(colors().faint));
            }
            list = list.push(
                button(
                    row![icon(icon::BOOKMARKED, 14.0).color(colors().accent), words]
                        .spacing(10)
                        .align_y(Alignment::Center),
                )
                .on_press_maybe(index.map(|i| Msg::Open(i, mark.page)))
                .width(Length::Fill)
                .padding([7, 8])
                .style(theme::nav(here)),
            );
        }
        scrollable(list)
            .style(theme::scroll)
            .height(Length::Fill)
            .into()
    }

    fn settings_panel(&self) -> Element<'_, Msg> {
        let s = &self.settings;
        let set = |setting: Setting| Msg::Set(setting);
        let choice = |label: &'static str, on: bool, setting: Setting| {
            seg_text(label.to_string(), on, set(setting))
        };
        let mut col = column![
            row![
                text("Reading settings")
                    .font(theme::HEAVY)
                    .size(18)
                    .width(Length::Fill),
                tip(
                    button(icon(icon::CLOSE, 16.0))
                        .on_press(Msg::TogglePanel)
                        .padding(7)
                        .style(theme::round_icon(false)),
                    "Close (O)",
                ),
            ]
            .align_y(Alignment::Center),
            labeled(
                "Read this series as",
                segments(vec![
                    choice(
                        "Long strip",
                        s.mode == Mode::Strip,
                        Setting::Mode(Mode::Strip)
                    ),
                    choice("Pages", s.mode == Mode::Pages, Setting::Mode(Mode::Pages)),
                ])
            ),
        ]
        .spacing(18);
        match s.mode {
            Mode::Pages => {
                col = col
                    .push(labeled(
                        "Direction",
                        segments(vec![
                            choice("Right to left", s.right_to_left, Setting::RightToLeft(true)),
                            choice(
                                "Left to right",
                                !s.right_to_left,
                                Setting::RightToLeft(false),
                            ),
                        ]),
                    ))
                    .push(labeled(
                        "Two pages side by side",
                        segments(vec![
                            choice("Off", !s.two_pages, Setting::TwoPages(false)),
                            choice("On", s.two_pages, Setting::TwoPages(true)),
                        ]),
                    ))
                    .push(labeled(
                        "Page size",
                        segments(vec![
                            choice("Fit", s.fit == Fit::Page, Setting::Fit(Fit::Page)),
                            choice("Width", s.fit == Fit::Width, Setting::Fit(Fit::Width)),
                            choice("Height", s.fit == Fit::Height, Setting::Fit(Fit::Height)),
                            choice(
                                "Original",
                                s.fit == Fit::Original,
                                Setting::Fit(Fit::Original),
                            ),
                        ]),
                    ));
            }
            Mode::Strip => {
                col = col
                    .push(labeled(
                        "Space between pages",
                        segments(vec![
                            choice("None", !s.gaps, Setting::Gaps(false)),
                            choice("Some", s.gaps, Setting::Gaps(true)),
                        ]),
                    ))
                    .push(slider_row(
                        "Width",
                        format!("{:.0}%", s.zoom * 100.0),
                        0.4..=2.0,
                        s.zoom,
                        0.05,
                        |v| Msg::Set(Setting::Zoom(v)),
                    ))
                    .push(slider_row(
                        "Auto-scroll speed",
                        format!("{:.0}", s.scroll_speed),
                        20.0..=800.0,
                        s.scroll_speed,
                        10.0,
                        |v| Msg::Set(Setting::Speed(v)),
                    ));
            }
        }
        col = col
            .push(labeled(
                "At the end of a chapter",
                segments(vec![
                    choice("Go on to the next", s.continuous, Setting::Continuous(true)),
                    choice("Stop", !s.continuous, Setting::Continuous(false)),
                ]),
            ))
            .push(heading("Clicking the page"))
            .push(labeled(
                "Layout",
                zone_choices(s.zones, self.zones_mirrored(), s.click_bars, self.accent),
            ))
            .push(labeled(
                "Swap sides",
                segments(vec![
                    choice("Off", !s.invert_zones, Setting::InvertZones(false)),
                    choice("On", s.invert_zones, Setting::InvertZones(true)),
                ]),
            ))
            .push(labeled(
                "Hide and show the bars",
                segments(vec![
                    choice("Off", !s.click_bars, Setting::ClickBars(false)),
                    choice("On", s.click_bars, Setting::ClickBars(true)),
                ]),
            ))
            .push(heading("Magnifying glass"))
            .push(labeled(
                "G shows it",
                segments(vec![
                    choice(
                        "Until pressed again",
                        s.magnifier == Magnifier::Toggle,
                        Setting::Magnifier(Magnifier::Toggle),
                    ),
                    choice(
                        "While held",
                        s.magnifier == Magnifier::Hold,
                        Setting::Magnifier(Magnifier::Hold),
                    ),
                ]),
            ))
            .push(heading("Image"))
            .push(labeled(
                "Crop white or black borders",
                segments(vec![
                    choice("Off", !s.crop, Setting::Crop(false)),
                    choice("On", s.crop, Setting::Crop(true)),
                ]),
            ))
            .push(slider_row(
                "Brightness",
                format!("{:.0}%", s.brightness * 100.0),
                0.3..=1.0,
                s.brightness,
                0.01,
                |v| Msg::Set(Setting::Brightness(v)),
            ))
            .push(slider_row(
                "Warmth",
                format!("{:.0}%", s.warmth * 100.0),
                0.0..=1.0,
                s.warmth,
                0.01,
                |v| Msg::Set(Setting::Warmth(v)),
            ))
            .push(slider_row(
                "Contrast",
                format!("{:+.0}", s.contrast * 100.0),
                -1.0..=1.0,
                s.contrast,
                0.05,
                |v| Msg::Set(Setting::Contrast(v)),
            ))
            .push(labeled(
                "Colour",
                segments(vec![
                    choice(
                        "As is",
                        !s.greyscale && !s.invert,
                        Setting::Colour {
                            greyscale: false,
                            invert: false,
                        },
                    ),
                    choice(
                        "Grey",
                        s.greyscale && !s.invert,
                        Setting::Colour {
                            greyscale: true,
                            invert: false,
                        },
                    ),
                    choice(
                        "Inverted",
                        s.invert,
                        Setting::Colour {
                            greyscale: false,
                            invert: true,
                        },
                    ),
                ]),
            ))
            .push(labeled(
                "Background",
                segments(vec![
                    choice(
                        "Look",
                        s.backdrop == Backdrop::Ink,
                        Setting::Backdrop(Backdrop::Ink),
                    ),
                    choice(
                        "Black",
                        s.backdrop == Backdrop::Black,
                        Setting::Backdrop(Backdrop::Black),
                    ),
                    choice(
                        "Grey",
                        s.backdrop == Backdrop::Gray,
                        Setting::Backdrop(Backdrop::Gray),
                    ),
                    choice(
                        "White",
                        s.backdrop == Backdrop::Paper,
                        Setting::Backdrop(Backdrop::Paper),
                    ),
                ]),
            ))
            .push(labeled(
                "Page number while the bars are hidden",
                segments(vec![
                    choice("Off", !s.page_number, Setting::PageNumber(false)),
                    choice("On", s.page_number, Setting::PageNumber(true)),
                ]),
            ));
        container(
            scrollable(col.padding([18, 20]))
                .style(theme::scroll)
                .height(Length::Fill),
        )
        .width(PANEL_W)
        .height(Length::Fill)
        .style(theme::fill(theme::colors().deep, 0.0))
        .into()
    }
}

/// A chapter's number over "Finished", "Next" and the like, and its title under it.
fn chapter_line<'a>(label: &'static str, ch: &'a ChapterRef) -> Element<'a, Msg> {
    let mut col = column![
        text(label).font(theme::SEMI).size(13).color(colors().muted),
        text(format!("Chapter {}", ch.number))
            .font(theme::BLACK)
            .size(30),
    ]
    .spacing(2);
    if let Some(title) = ch.title.as_deref().filter(|t| !t.trim().is_empty()) {
        col = col.push(
            text(title.trim().to_string())
                .size(14)
                .color(colors().muted),
        );
    }
    col.into()
}

fn rule<'a>() -> Element<'a, Msg> {
    container(space())
        .width(Length::Fill)
        .height(1)
        .style(theme::fill(theme::alpha(colors().text, 0.1), 0.0))
        .into()
}

fn read_button<'a>(chapter: &ChapterRef, msg: Msg) -> Element<'a, Msg> {
    button(
        row![
            icon(icon::PLAY, 15.0),
            text(format!("Read chapter {}", chapter.number))
                .font(theme::BOLD)
                .size(15)
        ]
        .spacing(9)
        .align_y(Alignment::Center),
    )
    .on_press(msg)
    .padding([12, 24])
    .style(theme::primary)
    .into()
}

fn status<'a>(words: String) -> Element<'a, Msg> {
    text(words).size(14).color(colors().muted).into()
}

/// A chapter above or below that didn't load, and a button to open it on its own, where a
/// failed chapter shows why and can be tried again.
fn failed<'a>(chapter: &ChapterRef, error: &str, open: Msg) -> Element<'a, Msg> {
    column![
        status(format!("Chapter {} didn't load: {error}", chapter.number)),
        read_button(chapter, open),
    ]
    .spacing(12)
    .into()
}

/// How many whole chapters lie between `current` and `next`, when any.
pub(super) fn missing(current: &ChapterRef, next: &ChapterRef) -> Option<u32> {
    let gap = next.number.value().floor() - current.number.value().floor() - 1.0;
    (gap >= 1.0).then_some(gap as u32)
}

/// The part of a page (`size` in pixels, drawn at `rect`) the magnifier shows around `p`.
fn lens_region(size: (u32, u32), rect: Rectangle, p: Point) -> Rectangle<u32> {
    let (iw, ih) = (size.0 as f32, size.1 as f32);
    let (sx, sy) = (iw / rect.width, ih / rect.height);
    let (w, h) = (
        (LENS / LENS_ZOOM * sx).min(iw),
        (LENS / LENS_ZOOM * sy).min(ih),
    );
    let cx = (p.x - rect.x) * sx;
    let cy = (p.y - rect.y) * sy;
    Rectangle {
        x: (cx - w / 2.0).clamp(0.0, iw - w) as u32,
        y: (cy - h / 2.0).clamp(0.0, ih - h) as u32,
        width: w as u32,
        height: h as u32,
    }
}

fn heading<'a>(label: &'a str) -> Element<'a, Msg> {
    text(label)
        .font(theme::HEAVY)
        .size(14)
        .color(colors().muted)
        .into()
}

/// The click layouts as small pages, each part in the color of what a click there does,
/// so they show what they are instead of only naming it. Drawn as the reader would act
/// now, so right-to-left and Swap sides show swapped.
fn zone_choices<'a>(current: Zones, mirror: bool, bars: bool, accent: Color) -> Element<'a, Msg> {
    let c = colors();
    let paint = move |action: Action| match action {
        Action::Forward => accent,
        Action::Back => theme::alpha(accent, 0.38),
        Action::Bars => theme::alpha(c.text, 0.1),
    };
    let mut cards = Row::new().spacing(8);
    for (zones, name) in [
        (Zones::Edges, "Sides"),
        (Zones::LShape, "L"),
        (Zones::Kindle, "Kindle"),
        (Zones::Off, "Off"),
    ] {
        // Three across by twelve down: the layouts split across in thirds, and down in
        // thirds or quarters.
        let mut page = Column::new();
        for r in 0..12 {
            let y = (r as f32 + 0.5) / 12.0;
            let mut line = Row::new().height(Length::Fill);
            for col in 0..3 {
                let x = (col as f32 + 0.5) / 3.0;
                let tone = paint(action(zones, x, y, mirror));
                line = line.push(
                    container(space())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .style(theme::fill(tone, 0.0)),
                );
            }
            page = page.push(line);
        }
        let page = container(page)
            .width(44)
            .height(60)
            .clip(true)
            .style(theme::fill(c.surface, 0.0));
        cards = cards.push(
            button(
                column![page, text(name).font(theme::SEMI).size(12)]
                    .spacing(6)
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            )
            .on_press(Msg::Set(Setting::Zones(zones)))
            .padding([8, 4])
            .width(Length::Fill)
            .style(theme::choice(current == zones)),
        );
    }
    let key = |tone: Color, what: &'a str| {
        row![
            container(space())
                .width(10)
                .height(10)
                .style(theme::fill(tone, 3.0)),
            text(what).size(12).color(c.muted),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
    };
    column![
        cards,
        row![
            key(paint(Action::Forward), "Next"),
            key(paint(Action::Back), "Previous"),
            key(
                paint(Action::Bars),
                if bars { "Shows the bars" } else { "Nothing" },
            ),
        ]
        .spacing(14),
    ]
    .spacing(10)
    .into()
}

fn labeled<'a>(label: &'a str, control: Element<'a, Msg>) -> Element<'a, Msg> {
    column![text(label).font(theme::SEMI).size(13), control]
        .spacing(8)
        .into()
}

fn slider_row<'a>(
    label: &'a str,
    value_label: String,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: impl Fn(f32) -> Msg + 'a,
) -> Element<'a, Msg> {
    column![
        row![
            text(label).font(theme::SEMI).size(13).width(Length::Fill),
            text(value_label).size(12).color(colors().muted)
        ],
        slider(range, value, on_change)
            .step(step)
            .style(theme::seek(colors().accent)),
    ]
    .spacing(8)
    .into()
}

fn segments<'a>(children: Vec<Element<'a, Msg>>) -> Element<'a, Msg> {
    container(Row::with_children(children).spacing(2))
        .padding(3)
        .style(theme::segments)
        .into()
}

fn seg<'a>(glyph: char, hint: &'a str, on: bool, msg: Msg) -> Element<'a, Msg> {
    tip(
        button(icon(glyph, 16.0))
            .on_press(msg)
            .padding([7, 11])
            .style(theme::segment(on)),
        hint,
    )
}

fn seg_text<'a>(label: String, on: bool, msg: Msg) -> Element<'a, Msg> {
    button(text(label).font(theme::SEMI).size(12))
        .on_press(msg)
        .padding([6, 10])
        .style(theme::segment(on))
        .into()
}

fn round<'a>(glyph: char, hint: &'a str, on: bool, msg: Msg) -> Element<'a, Msg> {
    round_maybe_on(glyph, hint, on, Some(msg))
}

fn round_maybe<'a>(glyph: char, hint: &'a str, msg: Option<Msg>) -> Element<'a, Msg> {
    round_maybe_on(glyph, hint, false, msg)
}

fn round_maybe_on<'a>(glyph: char, hint: &'a str, on: bool, msg: Option<Msg>) -> Element<'a, Msg> {
    tip(
        button(icon(glyph, 17.0))
            .on_press_maybe(msg)
            .padding(9)
            .style(theme::round_icon(on)),
        hint,
    )
}

/// A hint under a control.
fn tip<'a>(content: impl Into<Element<'a, Msg>>, label: &'a str) -> Element<'a, Msg> {
    tooltip(
        content,
        container(text(label).size(12)).padding([5, 9]),
        tooltip::Position::Bottom,
    )
    .gap(6)
    .delay(Duration::from_millis(350))
    .style(theme::tooltip)
    .into()
}

fn placeholder<'a>(label: String, width: Length, height: Length) -> Element<'a, Msg> {
    container(text(label).font(theme::BOLD).size(18).color(colors().faint))
        .center(Length::Fill)
        .width(width)
        .height(height)
        .style(theme::fill(theme::alpha(colors().text, 0.05), 4.0))
        .into()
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
        let rect = Rectangle {
            x: 100.0,
            y: 50.0,
            width: 500.0,
            height: 750.0,
        };
        let region = lens_region((2000, 3000), rect, Point::new(350.0, 425.0));
        let side = (LENS / LENS_ZOOM * 4.0) as u32;
        assert_eq!((region.width, region.height), (side, side));
        let centre = (region.x + region.width / 2) as i64;
        assert!(
            (centre - 1000).abs() <= 1,
            "centred on the pointer: {centre}"
        );
        // At the corner it stays inside the page.
        let corner = lens_region((2000, 3000), rect, Point::new(101.0, 51.0));
        assert_eq!((corner.x, corner.y), (0, 0));
    }
}
