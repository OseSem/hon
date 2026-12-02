//! The reader: lists a chapter's pages, fetches them in reading order, keeps only the pages
//! near what's on screen decoded, and saves progress as you read. Pages show as one long
//! strip or one or two at a time, with the tools Mihon, OpenComic and YACReader have: tap
//! zones, chapter transitions, zoom, a magnifier, image adjustments, bookmarks, auto-scroll
//! and saving pages.

mod view;
mod zones;

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use futures::{SinkExt, StreamExt};
use hon::commands::Ctx;
use hon_core::db::Series;
use hon_core::model::{ChapterRef, PageRef, SourceId};
use hon_core::sources::Source;
use iced::widget::image;
use iced::widget::operation::{self, AbsoluteOffset};
use iced::widget::scrollable;
use iced::{Color, Point, Task, window};
use tokio::runtime::Handle;

use crate::look::{self, Look};
use crate::settings::{Backdrop, Bookmark, Fit, Magnifier, Mode, Settings, Zones, toggle_bookmark};
use crate::strip::Strip;
use crate::theme;
use zones::Action;

pub const STRIP_ID: &str = "reader-strip";
const PAGE_ID: &str = "reader-page";
/// Height of the bar above the pages.
pub const BAR_H: f32 = 54.0;
/// Height of the page slider bar under the pages.
pub const BOTTOM_H: f32 = 50.0;
/// The progress line under the top bar.
const LINE_H: f32 = 2.0;
const THUMB_W: f32 = 96.0;
const THUMBS_W: f32 = THUMB_W + 40.0;
const PANEL_W: f32 = 340.0;
/// Page width at zoom 1, in logical pixels.
const BASE_WIDTH: f32 = 860.0;
/// Pages fetched at once.
const FETCH_AHEAD: usize = 4;
/// Decoded pages are capped at this many device pixels per logical pixel of display width.
const MAX_SCALE: f32 = 2.0;
/// Space between pages in the strip when gaps are on.
const GAP: f32 = 18.0;
/// The magnifier's size and how much it enlarges.
const LENS: f32 = 260.0;
const LENS_ZOOM: f32 = 2.4;

/// A page's bytes and its size in pixels.
type Fetched = (Arc<Vec<u8>>, (u32, u32));
/// A decoded page, its size in pixels, and the look and widest size it was decoded for.
type Decoded = (image::Handle, (u32, u32), Look, u32);

#[derive(Debug, Clone)]
pub enum Msg {
    Listed(u64, Result<Arc<Vec<PageRef>>, String>),
    Fetched(u64, usize, Result<Fetched, String>),
    Decoded(u64, usize, Result<Decoded, String>),
    Thumb(u64, usize, Result<image::Handle, String>),
    /// Jumps to a page.
    Seek(u16),
    Scrolled(scrollable::Viewport),
    /// Opens a chapter at its first page.
    Chapter(usize),
    /// Opens a chapter at its last page, for reading backwards into it.
    ChapterFromEnd(usize),
    /// Opens a chapter at a page, as a bookmark does.
    Open(usize, u32),
    PickChapter(ChapterChoice),
    /// Turns this many pages forward (back when negative) in page mode.
    Turn(i32),
    /// Where the pointer is over the pages.
    Pointer(Point),
    Click,
    DoubleClick,
    Set(Setting),
    ToggleBars,
    ToggleZoom,
    ToggleMagnifier,
    /// Shows or hides the magnifying glass, for holding G.
    Magnify(bool),
    Rotate,
    ToggleFullscreen,
    TogglePanel,
    Side(Side),
    ToggleBookmark,
    SavePage,
    Saved(Result<String, String>),
    ToggleAutoScroll,
    Frame(Instant),
    Retry,
    Close,
    Drag,
}

/// A reading setting changed in the reader.
#[derive(Debug, Clone, Copy)]
pub enum Setting {
    Mode(Mode),
    RightToLeft(bool),
    TwoPages(bool),
    Fit(Fit),
    Thumbnails(bool),
    Gaps(bool),
    Zones(Zones),
    InvertZones(bool),
    ClickBars(bool),
    Magnifier(Magnifier),
    PageNumber(bool),
    Brightness(f32),
    Warmth(f32),
    Speed(f32),
    Crop(bool),
    Contrast(f32),
    /// One of As is, Grey and Inverted.
    Colour {
        greyscale: bool,
        invert: bool,
    },
    Backdrop(Backdrop),
    Zoom(f32),
}

/// What the side panel lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Pages,
    Bookmarks,
}

/// The screen between chapters in page mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
}

/// A chapter in the reader's chapter picker.
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterChoice {
    index: usize,
    label: String,
}

impl std::fmt::Display for ChapterChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

enum Load {
    Listing,
    Ready,
    Failed(String),
}

#[derive(Default)]
struct Slot {
    bytes: Option<Arc<Vec<u8>>>,
    image: Option<image::Handle>,
    /// The decoded image's look and the widest it was decoded for.
    shown: Option<(Look, u32)>,
    decoding: bool,
    error: Option<String>,
    thumb: Option<image::Handle>,
    thumbing: bool,
}

pub struct Reader {
    pub series: Series,
    saved_pages: PathBuf,
    pub source_id: SourceId,
    source: Arc<dyn Source>,
    /// The source's chapters, ascending.
    chapters: Vec<ChapterRef>,
    choices: Vec<ChapterChoice>,
    index: usize,
    /// Bumped on every chapter change so late results of the previous one are dropped.
    generation: u64,
    load: Load,
    strip: Strip,
    slots: Vec<Slot>,
    offset: f32,
    /// The page shown in page mode; the first of the two with two pages.
    page: usize,
    window: (f32, f32),
    settings: Settings,
    /// The series' cover color, which `accent` is made from.
    cover_color: Option<Color>,
    accent: Color,
    resume_page: u32,
    current: Option<usize>,
    marked_read: bool,
    bookmarks: Vec<Bookmark>,
    bars: bool,
    panel: bool,
    side: Side,
    zoomed: bool,
    magnifier: bool,
    /// Quarter turns clockwise, in page mode.
    rotation: u8,
    fullscreen: bool,
    transition: Option<Edge>,
    pointer: Option<Point>,
    /// When auto-scroll last moved the strip, while it runs.
    autoscroll: Option<Instant>,
    /// Dropping it stops the running fetch.
    _fetch: Option<iced::task::Handle>,
}

pub struct Opening {
    pub series: Series,
    pub source: Arc<dyn Source>,
    pub chapters: Vec<ChapterRef>,
    pub index: usize,
    pub page: u32,
    pub window: (f32, f32),
    pub settings: Settings,
    pub cover_color: Option<Color>,
    pub bookmarks: Vec<Bookmark>,
    /// Where `s` saves the page on screen.
    pub saved_pages: PathBuf,
}

impl Reader {
    /// Back and forward swap sides when pages turn right to left, and again with Swap sides.
    fn zones_mirrored(&self) -> bool {
        (self.mode() == Mode::Pages && self.right_to_left()) ^ self.settings.invert_zones
    }

    /// Takes the series' color again, for a palette just switched to.
    pub fn recolor(&mut self) {
        self.accent = theme::vivid(self.cover_color);
    }

    pub fn open(rt: &Handle, o: Opening) -> (Reader, Task<Msg>) {
        let choices = o
            .chapters
            .iter()
            .enumerate()
            .map(|(index, c)| ChapterChoice {
                index,
                label: chapter_label(c),
            })
            .collect();
        let mut reader = Reader {
            series: o.series,
            source_id: o.source.id(),
            source: o.source,
            chapters: o.chapters,
            choices,
            index: o.index,
            generation: 0,
            load: Load::Listing,
            strip: Strip::new(0, BASE_WIDTH),
            slots: Vec::new(),
            offset: 0.0,
            page: 0,
            window: o.window,
            settings: o.settings,
            cover_color: o.cover_color,
            accent: theme::vivid(o.cover_color),
            resume_page: o.page,
            current: None,
            marked_read: false,
            bookmarks: o.bookmarks,
            saved_pages: o.saved_pages,
            bars: true,
            panel: false,
            side: Side::Pages,
            zoomed: false,
            magnifier: false,
            rotation: 0,
            fullscreen: false,
            transition: None,
            pointer: None,
            autoscroll: None,
            _fetch: None,
        };
        let task = reader.list(rt);
        (reader, task)
    }

    pub fn chapter(&self) -> &ChapterRef {
        &self.chapters[self.index]
    }

    pub fn settings(&self) -> Settings {
        self.settings
    }

    pub fn bookmarks(&self) -> &[Bookmark] {
        &self.bookmarks
    }

    pub fn mode(&self) -> Mode {
        self.settings.mode
    }

    pub fn right_to_left(&self) -> bool {
        self.settings.right_to_left
    }

    pub fn autoscrolling(&self) -> bool {
        self.autoscroll.is_some()
    }

    pub fn next(&self) -> Option<usize> {
        (self.index + 1 < self.chapters.len()).then_some(self.index + 1)
    }

    pub fn previous(&self) -> Option<usize> {
        self.index.checked_sub(1)
    }

    fn ready(&self) -> bool {
        matches!(self.load, Load::Ready)
    }

    /// The area the pages are drawn in.
    fn body(&self) -> (f32, f32) {
        let mut w = self.window.0;
        let mut h = self.window.1 - LINE_H;
        if self.settings.thumbnails && self.ready() {
            w -= THUMBS_W;
        }
        if self.panel {
            w -= PANEL_W;
        }
        if self.bars {
            h -= BAR_H + BOTTOM_H;
        }
        (w.max(240.0), h.max(200.0))
    }

    fn page_width(&self) -> f32 {
        (BASE_WIDTH * self.settings.zoom)
            .min(self.body().0 - 24.0)
            .max(200.0)
    }

    fn look(&self) -> Look {
        self.settings.look()
    }

    fn list(&mut self, rt: &Handle) -> Task<Msg> {
        // Unique across readers: a reader replaced in the same tab gets the same messages
        // as the old one's late results, which must not land in this one's pages.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.generation = NEXT.fetch_add(1, Ordering::Relaxed);
        self.load = Load::Listing;
        self.slots.clear();
        self.strip = Strip::new(0, self.page_width());
        self.offset = 0.0;
        self.page = 0;
        self.current = None;
        self.marked_read = false;
        self.transition = None;
        self.zoomed = false;
        self.autoscroll = None;
        self._fetch = None;
        let generation = self.generation;
        let source = self.source.clone();
        let chapter = self.chapter().clone();
        let job = rt.spawn(async move { source.pages(&chapter).await });
        Task::perform(job, move |r| {
            let r = match r {
                Ok(Ok(pages)) if pages.is_empty() => Err("the source listed no pages".into()),
                Ok(Ok(pages)) => Ok(Arc::new(pages)),
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(e) => Err(e.to_string()),
            };
            Msg::Listed(generation, r)
        })
    }

    /// Handles a message. Returns the follow-up work and a note to show, if any.
    pub fn update(&mut self, msg: Msg, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        let note = |r: anyhow::Result<()>| r.err().map(|e| format!("{e:#}"));
        match msg {
            Msg::Listed(g, _) if g != self.generation => (Task::none(), None),
            Msg::Fetched(g, i, _) | Msg::Decoded(g, i, _) | Msg::Thumb(g, i, _)
                if g != self.generation || i >= self.slots.len() =>
            {
                (Task::none(), None)
            }
            Msg::Listed(_, Err(e)) => {
                self.load = Load::Failed(e);
                (Task::none(), None)
            }
            Msg::Listed(_, Ok(pages)) => {
                self.load = Load::Ready;
                self.strip = Strip::new(pages.len(), self.page_width());
                self.strip
                    .set_gap(if self.settings.gaps { GAP } else { 0.0 }, 0.0);
                self.slots = (0..pages.len()).map(|_| Slot::default()).collect();
                let start = (self.resume_page as usize).min(pages.len() - 1);
                self.resume_page = 0;
                self.page = self.spread_of(start).start;
                self.offset = self.strip.top(start);
                let fetch = self.fetch(rt, pages, start);
                let scroll = self.scroll_to_offset();
                let note = note(self.track(ctx));
                (Task::batch([fetch, scroll]), note)
            }
            Msg::Fetched(_, i, Err(e)) => {
                self.slots[i].error = Some(e);
                (Task::none(), None)
            }
            Msg::Fetched(_, i, Ok((bytes, size))) => {
                self.slots[i].bytes = Some(bytes);
                let mut tasks = vec![];
                // The header's size stands in until the page is decoded, maybe cropped.
                if self.slots[i].shown.is_none() {
                    tasks.push(self.resize_page(i, size));
                }
                tasks.push(self.decode_window(rt));
                tasks.push(self.thumbs(rt));
                (Task::batch(tasks), None)
            }
            Msg::Decoded(_, i, result) => {
                self.slots[i].decoding = false;
                let mut tasks = vec![];
                match result {
                    Ok((handle, size, look, max)) => {
                        tasks.push(self.resize_page(i, size));
                        if self.window_pages().contains(&i) {
                            self.slots[i].image = Some(handle);
                            self.slots[i].shown = Some((look, max));
                        }
                    }
                    Err(e) => self.slots[i].error = Some(e),
                }
                // Settings may have changed while it decoded.
                tasks.push(self.decode_window(rt));
                (Task::batch(tasks), None)
            }
            Msg::Thumb(_, i, result) => {
                self.slots[i].thumbing = false;
                self.slots[i].thumb = result.ok();
                (Task::none(), None)
            }
            Msg::Seek(page) => {
                if self.slots.is_empty() {
                    return (Task::none(), None);
                }
                let page = (page as usize).min(self.slots.len() - 1);
                self.transition = None;
                self.zoomed = false;
                let mut tasks = Vec::new();
                match self.mode() {
                    Mode::Strip => {
                        self.offset = self.strip.top(page);
                        tasks.push(self.scroll_to_offset());
                    }
                    Mode::Pages => {
                        self.page = self.spread_of(page).start;
                        tasks.push(self.top_of_page());
                    }
                }
                let note = note(self.track(ctx));
                tasks.push(self.decode_window(rt));
                (Task::batch(tasks), note)
            }
            Msg::Scrolled(viewport) => {
                if self.mode() != Mode::Strip {
                    return (Task::none(), None);
                }
                self.offset = viewport.absolute_offset().y;
                let note = note(self.track(ctx));
                if self.strip.at_end(self.offset, self.body().1) {
                    self.autoscroll = None;
                }
                (self.decode_window(rt), note)
            }
            Msg::Turn(by) => self.turn(by, ctx, rt),
            Msg::Chapter(index) => self.go_to_chapter(index, 0, ctx, rt),
            Msg::ChapterFromEnd(index) => self.go_to_chapter(index, u32::MAX, ctx, rt),
            Msg::Open(index, page) if index == self.index => {
                self.update(Msg::Seek(page.min(u16::MAX as u32) as u16), ctx, rt)
            }
            Msg::Open(index, page) => self.go_to_chapter(index, page, ctx, rt),
            Msg::PickChapter(choice) => self.go_to_chapter(choice.index, 0, ctx, rt),
            Msg::Pointer(p) => {
                self.pointer = Some(p);
                (Task::none(), None)
            }
            Msg::Click => self.click(ctx, rt),
            Msg::DoubleClick => {
                if self.mode() == Mode::Pages && self.click_action() == Some(Action::Bars) {
                    self.zoomed = !self.zoomed;
                }
                (Task::none(), None)
            }
            Msg::Set(setting) => self.set(setting, rt),
            Msg::ToggleBars => {
                self.bars = !self.bars;
                (self.relayout(), None)
            }
            Msg::ToggleZoom => {
                self.zoomed = self.mode() == Mode::Pages && !self.zoomed;
                (Task::none(), None)
            }
            Msg::ToggleMagnifier => {
                self.magnifier = !self.magnifier;
                (Task::none(), None)
            }
            Msg::Magnify(on) => {
                self.magnifier = on;
                (Task::none(), None)
            }
            Msg::Rotate => {
                self.rotation = (self.rotation + 1) % 4;
                (Task::none(), None)
            }
            Msg::ToggleFullscreen => {
                self.fullscreen = !self.fullscreen;
                let mode = if self.fullscreen {
                    window::Mode::Fullscreen
                } else {
                    window::Mode::Windowed
                };
                (
                    window::latest().and_then(move |id| window::set_mode(id, mode)),
                    None,
                )
            }
            Msg::TogglePanel => {
                self.panel = !self.panel;
                (self.relayout(), None)
            }
            Msg::Side(side) => {
                self.side = side;
                if !self.settings.thumbnails {
                    return self.set(Setting::Thumbnails(true), rt);
                }
                (Task::none(), None)
            }
            Msg::ToggleBookmark => {
                if self.ready() {
                    let mark = Bookmark {
                        chapter: self.chapter().number.to_string(),
                        page: self.current_page() as u32,
                    };
                    toggle_bookmark(&mut self.bookmarks, mark);
                }
                (Task::none(), None)
            }
            Msg::SavePage => (self.save_page(rt), None),
            Msg::Saved(Ok(path)) => (Task::none(), Some(format!("Saved the page to {path}"))),
            Msg::Saved(Err(e)) => (Task::none(), Some(format!("Couldn't save the page: {e}"))),
            Msg::ToggleAutoScroll => {
                self.autoscroll = match self.autoscroll {
                    Some(_) => None,
                    None if self.mode() == Mode::Strip && self.ready() => Some(Instant::now()),
                    None => None,
                };
                (Task::none(), None)
            }
            Msg::Frame(now) => {
                let Some(last) = self.autoscroll else {
                    return (Task::none(), None);
                };
                self.autoscroll = Some(now);
                let dy =
                    now.duration_since(last).as_secs_f32().min(0.1) * self.settings.scroll_speed;
                (self.scroll_by(dy), None)
            }
            Msg::Retry => (self.list(rt), None),
            Msg::Drag => (window::latest().and_then(window::drag), None),
            // The app closes the reader.
            Msg::Close => (Task::none(), None),
        }
    }

    pub fn fullscreen(&self) -> bool {
        self.fullscreen
    }

    /// Whether the window is full screen, however it got there or left.
    pub fn set_fullscreen(&mut self, on: bool) {
        self.fullscreen = on;
    }

    /// Bars hidden or full screen: nothing but the pages should show.
    pub fn immersive(&self) -> bool {
        !self.bars || self.fullscreen
    }

    /// Esc inside the reader: leaves zoom, the magnifier, then the settings panel. `None`
    /// when there's none of those to leave; the app then leaves full screen, or closes the
    /// reader when the window isn't full screen.
    pub fn escape(&mut self) -> Option<Task<Msg>> {
        if self.zoomed {
            self.zoomed = false;
        } else if self.magnifier {
            self.magnifier = false;
        } else if self.panel {
            self.panel = false;
            return Some(self.relayout());
        } else {
            return None;
        }
        Some(Task::none())
    }

    fn set(&mut self, setting: Setting, rt: &Handle) -> (Task<Msg>, Option<String>) {
        let s = &mut self.settings;
        let mut tasks = vec![];
        match setting {
            Setting::Mode(mode) => {
                if mode == s.mode {
                    return (Task::none(), None);
                }
                let at = self.current_page();
                self.settings.mode = mode;
                self.transition = None;
                self.zoomed = false;
                self.autoscroll = None;
                match mode {
                    Mode::Pages => self.page = self.spread_of(at).start,
                    Mode::Strip => {
                        self.offset = self.strip.top(at);
                        tasks.push(self.scroll_to_offset());
                    }
                }
            }
            Setting::RightToLeft(on) => s.right_to_left = on,
            Setting::TwoPages(on) => {
                s.two_pages = on;
                self.page = self.spread_of(self.page).start;
            }
            Setting::Fit(fit) => {
                s.fit = fit;
                tasks.push(self.top_of_page());
            }
            Setting::Thumbnails(on) => {
                s.thumbnails = on;
                tasks.push(self.thumbs(rt));
                tasks.push(self.relayout());
            }
            Setting::Gaps(on) => {
                s.gaps = on;
                self.offset = self.strip.set_gap(if on { GAP } else { 0.0 }, self.offset);
                tasks.push(self.scroll_to_offset());
            }
            Setting::Zones(zones) => s.zones = zones,
            Setting::InvertZones(on) => s.invert_zones = on,
            Setting::ClickBars(on) => s.click_bars = on,
            Setting::Magnifier(m) => {
                s.magnifier = m;
                self.magnifier = false;
            }
            Setting::PageNumber(on) => s.page_number = on,
            Setting::Brightness(v) => s.brightness = v.clamp(0.3, 1.0),
            Setting::Warmth(v) => s.warmth = v.clamp(0.0, 1.0),
            Setting::Speed(v) => s.scroll_speed = v.clamp(20.0, 1200.0),
            Setting::Crop(on) => s.crop = on,
            Setting::Contrast(v) => s.contrast = v.clamp(-1.0, 1.0),
            Setting::Colour { greyscale, invert } => {
                s.greyscale = greyscale;
                s.invert = invert;
            }
            Setting::Backdrop(b) => s.backdrop = b,
            Setting::Zoom(v) => {
                s.zoom = v.clamp(0.4, 3.0);
                tasks.push(self.relayout());
            }
        }
        tasks.push(self.decode_window(rt));
        (Task::batch(tasks), None)
    }

    /// What a click where the pointer is does, by the tap-zone layout.
    fn click_action(&self) -> Option<Action> {
        let p = self.pointer?;
        let (w, h) = self.body();
        Some(zones::action(
            self.settings.zones,
            p.x / w,
            p.y / h,
            self.zones_mirrored(),
        ))
    }

    fn click(&mut self, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        if self.zoomed || !self.ready() {
            return (Task::none(), None);
        }
        let step = self.body().1 * 0.85;
        match (self.click_action(), self.mode()) {
            (Some(Action::Bars) | None, _) if !self.settings.click_bars => (Task::none(), None),
            (Some(Action::Bars) | None, _) => self.update(Msg::ToggleBars, ctx, rt),
            (Some(Action::Back), Mode::Pages) => self.turn(-1, ctx, rt),
            (Some(Action::Forward), Mode::Pages) => self.turn(1, ctx, rt),
            (Some(Action::Back), Mode::Strip) => (self.scroll_by(-step), None),
            (Some(Action::Forward), Mode::Strip) => (self.scroll_by(step), None),
        }
    }

    fn go_to_chapter(
        &mut self,
        index: usize,
        page: u32,
        ctx: &Ctx,
        rt: &Handle,
    ) -> (Task<Msg>, Option<String>) {
        let forward = index > self.index;
        let note = if forward {
            self.mark_read(ctx).err().map(|e| format!("{e:#}"))
        } else {
            None
        };
        self.index = index.min(self.chapters.len() - 1);
        self.resume_page = page;
        (self.list(rt), note)
    }

    /// Turns pages in page mode. Past either end comes the screen between chapters, and
    /// past that the next or previous chapter.
    fn turn(&mut self, by: i32, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        if self.slots.is_empty() || by == 0 {
            return (Task::none(), None);
        }
        match (self.transition, by > 0) {
            (Some(Edge::End), true) => {
                return match self.next() {
                    Some(next) => self.go_to_chapter(next, 0, ctx, rt),
                    None => (Task::none(), None),
                };
            }
            (Some(Edge::Start), false) => {
                return match self.previous() {
                    Some(previous) => self.go_to_chapter(previous, u32::MAX, ctx, rt),
                    None => (Task::none(), None),
                };
            }
            (Some(_), _) => {
                self.transition = None;
                return (Task::none(), None);
            }
            (None, _) => {}
        }
        let spreads = self.spreads();
        let at = spreads
            .iter()
            .position(|r| r.contains(&self.page))
            .unwrap_or(0);
        let target = at as i64 + by as i64;
        if target >= spreads.len() as i64 {
            self.transition = Some(Edge::End);
            let note = self.mark_read(ctx).err().map(|e| format!("{e:#}"));
            return (Task::none(), note);
        }
        if target < 0 {
            self.transition = Some(Edge::Start);
            return (Task::none(), None);
        }
        self.page = spreads[target as usize].start;
        self.zoomed = false;
        let top = self.top_of_page();
        let note = self.track(ctx).err().map(|e| format!("{e:#}"));
        (Task::batch([self.decode_window(rt), top]), note)
    }

    /// In page mode fit to width or height, a new page starts at its top left.
    fn top_of_page(&self) -> Task<Msg> {
        operation::scroll_to(PAGE_ID, AbsoluteOffset { x: 0.0, y: 0.0 })
    }

    fn scroll_to_offset(&self) -> Task<Msg> {
        operation::scroll_to(
            STRIP_ID,
            AbsoluteOffset {
                x: 0.0,
                y: self.offset,
            },
        )
    }

    /// Takes in the window's new size.
    pub fn set_window(&mut self, window: (f32, f32)) -> Task<Msg> {
        if window == self.window {
            return Task::none();
        }
        self.window = window;
        self.relayout()
    }

    /// Fits the strip to the space it has now, keeping the same spot of the page in view.
    fn relayout(&mut self) -> Task<Msg> {
        let width = self.page_width();
        if (width - self.strip.width()).abs() < 0.5 {
            return Task::none();
        }
        self.offset = self.strip.set_width(width, self.offset);
        self.scroll_to_offset()
    }

    /// Records a page's size; keeps what's on screen still when a page above it changes.
    fn resize_page(&mut self, i: usize, size: (u32, u32)) -> Task<Msg> {
        let delta = self.strip.set_size(i, size, self.offset);
        if delta == 0.0 || self.mode() != Mode::Strip {
            return Task::none();
        }
        self.offset += delta;
        self.scroll_to_offset()
    }

    pub fn scroll_by(&self, dy: f32) -> Task<Msg> {
        match self.mode() {
            Mode::Strip => operation::scroll_by(STRIP_ID, AbsoluteOffset { x: 0.0, y: dy }),
            Mode::Pages => operation::scroll_by(PAGE_ID, AbsoluteOffset { x: 0.0, y: dy }),
        }
    }

    pub fn viewport_height(&self) -> f32 {
        self.body().1
    }

    /// The pages shown together in page mode: one, or two with two pages on.
    fn spreads(&self) -> Vec<std::ops::Range<usize>> {
        if self.settings.two_pages {
            self.strip.spreads()
        } else {
            (0..self.slots.len()).map(|i| i..i + 1).collect()
        }
    }

    fn spread_of(&self, page: usize) -> std::ops::Range<usize> {
        self.spreads()
            .into_iter()
            .find(|r| r.contains(&page))
            .unwrap_or(page..page + 1)
    }

    fn current_page(&self) -> usize {
        match self.mode() {
            Mode::Strip => self.strip.current(self.offset, self.body().1),
            Mode::Pages => self.page,
        }
    }

    /// The pages worth keeping decoded.
    fn window_pages(&self) -> std::ops::Range<usize> {
        match self.mode() {
            Mode::Strip => self.strip.window(self.offset, self.body().1),
            Mode::Pages => {
                let spread = self.spread_of(self.page);
                spread.start.saturating_sub(1)..(spread.end + 2).min(self.slots.len())
            }
        }
    }

    /// The widest a decoded page needs to be, in pixels.
    fn decode_width(&self) -> u32 {
        let points = match (self.mode(), self.settings.fit) {
            (Mode::Strip, _) => self.strip.width(),
            (Mode::Pages, Fit::Original) => return u32::MAX,
            (Mode::Pages, _) => self.body().0,
        };
        (points * MAX_SCALE) as u32
    }

    /// Fetches every page, starting at `start` and going on in reading order, then the
    /// ones before it, `FETCH_AHEAD` at a time.
    fn fetch(&mut self, rt: &Handle, pages: Arc<Vec<PageRef>>, start: usize) -> Task<Msg> {
        let generation = self.generation;
        let source = self.source.clone();
        let (mut tx, rx) = futures::channel::mpsc::channel(FETCH_AHEAD);
        rt.spawn(async move {
            let order: Vec<usize> = (start..pages.len()).chain((0..start).rev()).collect();
            let mut results = futures::stream::iter(order)
                .map(|i| {
                    let source = source.clone();
                    let page = pages[i].clone();
                    async move { (i, fetch_page(source.as_ref(), &page).await) }
                })
                .buffered(FETCH_AHEAD);
            while let Some(result) = results.next().await {
                if tx.send(result).await.is_err() {
                    return;
                }
            }
        });
        let (task, handle) =
            Task::run(rx, move |(i, r)| Msg::Fetched(generation, i, r)).abortable();
        self._fetch = Some(handle.abort_on_drop());
        task
    }

    /// Decodes the fetched pages near what's on screen that aren't decoded as they should
    /// be now, and drops the decoded ones away from it. A page keeps showing its old
    /// decode until the new one is ready.
    fn decode_window(&mut self, rt: &Handle) -> Task<Msg> {
        let window = self.window_pages();
        let max_width = self.decode_width();
        let look = self.look();
        let mut tasks = Vec::new();
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if !window.contains(&i) {
                slot.image = None;
                slot.shown = None;
                continue;
            }
            let Some(bytes) = slot.bytes.clone() else {
                continue;
            };
            if slot.decoding || slot.error.is_some() {
                continue;
            }
            // Decoded for a width within a fifth of today's is close enough.
            let current = match slot.shown {
                Some((shown, max)) if slot.image.is_some() => {
                    shown == look && max >= max_width / 5 * 4
                }
                _ => false,
            };
            if current {
                continue;
            }
            slot.decoding = true;
            let generation = self.generation;
            let job = rt.spawn_blocking(move || decode(&bytes, max_width, look));
            tasks.push(Task::perform(job, move |r| {
                let r = r
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| format!("{e:#}")));
                Msg::Decoded(generation, i, r)
            }));
        }
        Task::batch(tasks)
    }

    /// Makes the missing thumbnails of fetched pages, while the thumbnails show.
    fn thumbs(&mut self, rt: &Handle) -> Task<Msg> {
        if !self.settings.thumbnails {
            return Task::none();
        }
        let mut tasks = Vec::new();
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let Some(bytes) = slot.bytes.clone() else {
                continue;
            };
            if slot.thumb.is_some() || slot.thumbing {
                continue;
            }
            slot.thumbing = true;
            let generation = self.generation;
            let width = (THUMB_W * MAX_SCALE) as u32;
            let job = rt.spawn_blocking(move || decode(&bytes, width, Look::default()));
            tasks.push(Task::perform(job, move |r| {
                let r = r
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map(|(handle, ..)| handle).map_err(|e| format!("{e:#}")));
                Msg::Thumb(generation, i, r)
            }));
        }
        Task::batch(tasks)
    }

    /// Writes the page on screen to the series' download folder.
    fn save_page(&self, rt: &Handle) -> Task<Msg> {
        let page = self.current_page();
        let Some(bytes) = self.slots.get(page).and_then(|s| s.bytes.clone()) else {
            return Task::done(Msg::Saved(Err("the page hasn't loaded yet".into())));
        };
        let dir = self.saved_pages.clone();
        let name = format!("Chapter {} page {}", self.chapter().number, page + 1);
        let job = rt.spawn_blocking(move || {
            let ext = ::image::guess_format(&bytes)
                .ok()
                .and_then(|f| f.extensions_str().first().copied())
                .unwrap_or("jpg");
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!("{name}.{ext}"));
            std::fs::write(&path, bytes.as_slice())?;
            anyhow::Ok(path.display().to_string())
        });
        Task::perform(job, |r| {
            Msg::Saved(
                r.map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| format!("{e:#}"))),
            )
        })
    }

    /// Saves the page being read, and marks the chapter read once its end is on screen.
    fn track(&mut self, ctx: &Ctx) -> anyhow::Result<()> {
        if self.slots.is_empty() {
            return Ok(());
        }
        let page = self.current_page();
        if self.current != Some(page) {
            self.current = Some(page);
            let total = self.slots.len() as u32;
            let number = self.chapter().number;
            ctx.db
                .save_page(self.series.id, number, &self.source_id, page as u32, total)?;
        }
        let at_end = match self.mode() {
            Mode::Strip => self.strip.at_end(self.offset, self.body().1),
            Mode::Pages => self.spread_of(page).end == self.slots.len(),
        };
        if at_end {
            self.mark_read(ctx)?;
        }
        Ok(())
    }

    fn mark_read(&mut self, ctx: &Ctx) -> anyhow::Result<()> {
        if self.marked_read || self.slots.is_empty() {
            return Ok(());
        }
        self.marked_read = true;
        ctx.db
            .set_read(self.series.id, self.chapter().number, true)?;
        ctx.tracked_read(self.series.id)
    }

    fn bookmarked(&self, page: usize) -> bool {
        let chapter = self.chapter().number.to_string();
        self.bookmarks
            .iter()
            .any(|b| b.chapter == chapter && b.page as usize == page)
    }
}

fn chapter_label(c: &ChapterRef) -> String {
    match &c.title {
        Some(title) if !title.trim().is_empty() => {
            format!("Chapter {}: {}", c.number, title.trim())
        }
        _ => format!("Chapter {}", c.number),
    }
}

async fn fetch_page(source: &dyn Source, page: &PageRef) -> Result<Fetched, String> {
    let bytes = source
        .fetch_page(page)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let size = page_size(&bytes)?;
    Ok((Arc::new(bytes), size))
}

/// Decodes a page with `look`, scaled down to `max_width` when it's wider.
fn decode(bytes: &[u8], max_width: u32, look: Look) -> anyhow::Result<Decoded> {
    let rgba = look::render(bytes, max_width, look)?;
    let (w, h) = rgba.dimensions();
    Ok((
        image::Handle::from_rgba(w, h, rgba.into_raw()),
        (w, h),
        look,
        max_width,
    ))
}

/// A page's size from its header, without decoding it.
fn page_size(bytes: &[u8]) -> Result<(u32, u32), String> {
    ::image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_dimensions()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use hon_core::db::Db;
    use hon_core::local::LocalSource;

    use super::*;

    #[test]
    fn a_replaced_readers_late_results_are_dropped() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let source: Arc<dyn Source> = Arc::new(LocalSource::new(Vec::new()));
        let open = || {
            let opening = Opening {
                series: Series {
                    id: 1,
                    title: "T".into(),
                },
                chapters: vec![ChapterRef {
                    source: source.id(),
                    id: "c".into(),
                    number: hon_core::model::ChapterNo::parse("1").unwrap(),
                    title: None,
                    published: None,
                }],
                source: source.clone(),
                index: 0,
                page: 0,
                window: (800.0, 600.0),
                settings: Settings::default(),
                cover_color: None,
                bookmarks: Vec::new(),
                saved_pages: PathBuf::new(),
            };
            Reader::open(rt.handle(), opening).0
        };
        let old = open();
        let mut new = open();
        assert_ne!(old.generation, new.generation);

        let ctx = Ctx {
            sources: Vec::new(),
            db: Db::open_in_memory().unwrap(),
            config: hon::config::Config {
                format: Default::default(),
                viewer: None,
                reader: Default::default(),
                download_dir: PathBuf::new(),
                library: Vec::new(),
                opencomic: None,
                suggestions: false,
            },
            tracking: None,
        };
        // Listing, so no slots yet: a late thumbnail for page 5 used to index past them.
        for g in [old.generation, new.generation] {
            let _ = new.update(Msg::Thumb(g, 5, Err("x".into())), &ctx, rt.handle());
            let _ = new.update(Msg::Decoded(g, 5, Err("x".into())), &ctx, rt.handle());
        }
        assert!(matches!(new.load, Load::Listing));
    }
}
