//! The reader: lists a chapter's pages, fetches them in reading order, keeps only the pages
//! near what's on screen decoded, and saves progress as you read. Pages show as one long
//! strip or one or two at a time, with the tools Mihon, OpenComic and YACReader have: tap
//! zones, chapter transitions, zoom, a magnifier, image adjustments, bookmarks, auto-scroll
//! and saving pages.
//!
//! Chapters can run on into each other. In the strip, the next chapter loads below the one
//! being read as its end nears, after a break the size of the end-of-chapter card, and the
//! one before loads above once you scroll up into the break over the first page. In page
//! mode, turning past the last page opens the next chapter, and turning back from the first
//! opens the one before at its last page.

pub mod kept;
pub(crate) mod view;
mod zones;

use std::io::Cursor;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::task::widget::{self as operation, AbsoluteOffset};
use crate::task::{Op, Task, window};
use crate::theme::Color;
use crate::ui::Picture;
use futures::{SinkExt, StreamExt};
use hon::commands::Ctx;
use hon_core::db::Series;
use hon_core::model::{ChapterRef, PageRef, SourceId};
use hon_core::sources::Source;
use tokio::runtime::Handle;
use tokio::sync::Semaphore;

use crate::look::{self, Look};
use crate::settings::{Backdrop, Bookmark, Fit, Magnifier, Mode, Settings, Zones, toggle_bookmark};
use crate::strip::{FOOTER_H, Strip};
use crate::theme;
use zones::Action;

pub const STRIP_ID: &str = "reader-strip";
const PAGE_ID: &str = "reader-page";
/// Height of the bar above the pages.
pub const BAR_H: f32 = 54.0;
/// Height of the page slider bar under the pages.
pub const BOTTOM_H: f32 = 50.0;
/// The progress line under the top bar.
pub const LINE_H: f32 = 2.0;
const THUMB_W: f32 = 96.0;
const THUMBS_W: f32 = THUMB_W + 40.0;
const PANEL_W: f32 = 340.0;
/// Page width at zoom 1, in logical pixels.
const BASE_WIDTH: f32 = 860.0;
/// Pages fetched at once.
const FETCH_AHEAD: usize = 4;
/// Decoded pages are capped at this many device pixels per logical pixel of display width,
/// whatever the display's own scale.
const MAX_SCALE: f32 = 2.0;
/// Space between pages in the strip when gaps are on.
const GAP: f32 = 18.0;
/// The magnifier's size and how much it enlarges.
const LENS: f32 = 260.0;
const LENS_ZOOM: f32 = 2.4;

/// Pages decoding at once: each holds a page's pixels while it works, so more at once is
/// more memory, and a chapter's thumbnails would otherwise all decode together.
const DECODES_AT_ONCE: usize = 3;
static DECODING: Semaphore = Semaphore::const_new(DECODES_AT_ONCE);
/// Thumbnails take their own turns, one at a time, so pages coming into view don't wait
/// behind a chapter's worth of them.
static THUMBING: Semaphore = Semaphore::const_new(1);

/// A page's size in pixels, and where its bytes are kept when asking for them again would
/// mean downloading them again. A page read from a file is read again when it's decoded.
type Fetched = (Option<Kept>, (u32, u32));

/// A downloaded page's bytes until its chapter is closed: in a file of the chapter's own,
/// so a chapter's pages don't all sit in memory, or in memory when the file can't be written.
#[derive(Debug, Clone)]
pub enum Kept {
    File(PathBuf),
    Memory(Arc<Vec<u8>>),
}
/// A decoded page, its size in pixels before turning, and the look, widest size and quarter
/// turns it was decoded for.
type Decoded = (Picture, (u32, u32), Look, u32, u8);

#[derive(Debug, Clone)]
pub enum Msg {
    Listed(u64, Result<Arc<Vec<PageRef>>, String>),
    Fetched(u64, usize, Result<Fetched, String>),
    Decoded(u64, usize, Result<Decoded, String>),
    Thumb(u64, usize, Result<Picture, String>),
    /// Jumps to a page.
    Seek(u16),
    /// Where the strip is scrolled to: its top, in points.
    Scrolled(f32),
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
    Pointer(gpui::Point<f32>),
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
    Continuous(bool),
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
    label: gpui::SharedString,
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
    /// The page was fetched: its size is known, and it can be decoded.
    fetched: bool,
    /// Its bytes, kept only for a page that isn't read from a file.
    bytes: Option<Kept>,
    image: Option<Picture>,
    /// The decoded image's look, the widest it was decoded for, and its quarter turns.
    shown: Option<(Look, u32, u8)>,
    decoding: bool,
    error: Option<String>,
    thumb: Option<Picture>,
    thumbing: bool,
}

/// One chapter's pages. The reader keeps the chapter being read and, in a continuous strip,
/// the ones right above and below it.
struct Section {
    /// The chapter, as an index into the reader's chapters.
    index: usize,
    /// Unique to this listing, so late results of a section that's gone are dropped.
    generation: u64,
    load: Load,
    strip: Strip,
    pages: Arc<Vec<PageRef>>,
    slots: Vec<Slot>,
    marked_read: bool,
    /// Where downloaded pages are kept, deleted with the section.
    kept: Option<kept::ChapterDir>,
    /// Dropping it stops the running fetch.
    _fetch: Option<crate::task::AbortOnDrop>,
}

impl Section {
    /// Starts listing a chapter's pages.
    fn list(
        index: usize,
        chapter: ChapterRef,
        source: Arc<dyn Source>,
        width: f32,
        rt: &Handle,
    ) -> (Section, Task<Msg>) {
        // Unique across readers: a reader replaced in the same tab gets the same messages
        // as the old one's late results, which must not land in this one's pages.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let generation = NEXT.fetch_add(1, Ordering::Relaxed);
        let job = rt.spawn(async move { source.pages(&chapter).await });
        let task = Task::perform(job, move |r| {
            let r = match r {
                Ok(Ok(pages)) if pages.is_empty() => Err("the source listed no pages".into()),
                Ok(Ok(pages)) => Ok(Arc::new(pages)),
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(e) => Err(e.to_string()),
            };
            Msg::Listed(generation, r)
        });
        let section = Section {
            index,
            generation,
            load: Load::Listing,
            strip: Strip::new(0, width),
            pages: Arc::default(),
            slots: Vec::new(),
            marked_read: false,
            kept: None,
            _fetch: None,
        };
        (section, task)
    }

    fn ready(&self) -> bool {
        matches!(self.load, Load::Ready)
    }

    fn listing(&self) -> bool {
        matches!(self.load, Load::Listing)
    }

    /// How tall its pages are in the strip.
    fn height(&self) -> f32 {
        self.strip.top(self.strip.len())
    }

    /// Takes in the listed pages and starts fetching them from `start`.
    fn listed(
        &mut self,
        pages: Arc<Vec<PageRef>>,
        start: usize,
        width: f32,
        gap: f32,
        source: Arc<dyn Source>,
        rt: &Handle,
    ) -> Task<Msg> {
        self.load = Load::Ready;
        self.strip = Strip::new(pages.len(), width);
        self.strip.set_gap(gap, 0.0);
        self.slots = (0..pages.len()).map(|_| Slot::default()).collect();
        self.pages = pages.clone();
        self.fetch(source, rt, pages, start)
    }

    /// Fetches every page, starting at `start` and going on in reading order, then the
    /// ones before it, `FETCH_AHEAD` at a time.
    fn fetch(
        &mut self,
        source: Arc<dyn Source>,
        rt: &Handle,
        pages: Arc<Vec<PageRef>>,
        start: usize,
    ) -> Task<Msg> {
        let generation = self.generation;
        if self.kept.is_none() && !pages.iter().all(hon_core::local::on_disk) {
            self.kept = kept::chapter_dir();
        }
        let kept = self.kept.as_ref().map(|dir| dir.path().to_path_buf());
        let (mut tx, rx) = futures::channel::mpsc::channel(FETCH_AHEAD);
        rt.spawn(async move {
            let order: Vec<usize> = (start..pages.len()).chain((0..start).rev()).collect();
            let mut results = futures::stream::iter(order)
                .map(|i| {
                    let source = source.clone();
                    let page = pages[i].clone();
                    let file = kept.as_ref().map(|dir| dir.join(i.to_string()));
                    async move { (i, fetch_page(source.as_ref(), &page, file).await) }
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

    /// A page's bytes: the ones kept, else read from the chapter's file again.
    fn bytes(
        &self,
        i: usize,
        source: &Arc<dyn Source>,
    ) -> impl Future<Output = Result<Arc<Vec<u8>>, String>> + Send + use<> {
        let kept = self.slots[i].bytes.clone();
        let (source, page) = (source.clone(), self.pages[i].clone());
        async move {
            match kept {
                Some(Kept::Memory(bytes)) => Ok(bytes),
                Some(Kept::File(file)) => tokio::fs::read(&file)
                    .await
                    .map(Arc::new)
                    .map_err(|e| format!("reading {}: {e}", file.display())),
                None => source
                    .fetch_page(&page)
                    .await
                    .map(Arc::new)
                    .map_err(|e| format!("{e:#}")),
            }
        }
    }

    /// Decodes the fetched pages in `window` that aren't decoded as they should be now,
    /// and drops the decoded ones outside it. A page keeps showing its old decode until
    /// the new one is ready.
    fn decode(
        &mut self,
        window: Range<usize>,
        max_width: u32,
        look: Look,
        turns: u8,
        source: &Arc<dyn Source>,
        rt: &Handle,
    ) -> Task<Msg> {
        let mut tasks = Vec::new();
        for i in 0..self.slots.len() {
            let slot = &mut self.slots[i];
            if !window.contains(&i) {
                slot.image = None;
                slot.shown = None;
                continue;
            }
            if !slot.fetched || slot.decoding || slot.error.is_some() {
                continue;
            }
            // Decoded for a width within a fifth of today's is close enough.
            let current = match slot.shown {
                Some((shown, max, turned)) if slot.image.as_ref().is_some_and(|p| !p.purged()) => {
                    shown == look && turned == turns && max >= max_width / 5 * 4
                }
                _ => false,
            };
            if current {
                continue;
            }
            slot.decoding = true;
            let generation = self.generation;
            let job = rt.spawn(decoded(
                self.bytes(i, source),
                max_width,
                look,
                turns,
                &DECODING,
            ));
            tasks.push(Task::perform(job, move |r| {
                Msg::Decoded(generation, i, r.unwrap_or_else(|e| Err(e.to_string())))
            }));
        }
        Task::batch(tasks)
    }

    /// Makes the missing thumbnails of fetched pages.
    fn thumbs(&mut self, width: u32, source: &Arc<dyn Source>, rt: &Handle) -> Task<Msg> {
        let mut tasks = Vec::new();
        for i in 0..self.slots.len() {
            let slot = &mut self.slots[i];
            if !slot.fetched || slot.thumb.as_ref().is_some_and(|t| !t.purged()) || slot.thumbing {
                continue;
            }
            slot.thumbing = true;
            let generation = self.generation;
            let job = rt.spawn(decoded(
                self.bytes(i, source),
                width,
                Look::default(),
                0,
                &THUMBING,
            ));
            tasks.push(Task::perform(job, move |r| {
                let r = r.unwrap_or_else(|e| Err(e.to_string()));
                Msg::Thumb(generation, i, r.map(|(handle, ..)| handle))
            }));
        }
        Task::batch(tasks)
    }
}

/// Decodes a page once its bytes are there, a few pages at a time.
async fn decoded(
    bytes: impl Future<Output = Result<Arc<Vec<u8>>, String>>,
    max_width: u32,
    look: Look,
    quarter_turns: u8,
    turns: &Semaphore,
) -> Result<Decoded, String> {
    let _turn = turns.acquire().await.map_err(|e| e.to_string())?;
    let bytes = bytes.await?;
    tokio::task::spawn_blocking(move || decode(&bytes, max_width, look, quarter_turns))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

pub struct Reader {
    pub series: Series,
    saved_pages: PathBuf,
    pub source_id: SourceId,
    source: Arc<dyn Source>,
    /// The source's chapters, ascending.
    chapters: Vec<ChapterRef>,
    choices: Vec<ChapterChoice>,
    /// The chapter being read.
    sec: Section,
    /// In a continuous strip, the chapter before, once scrolled up to.
    above: Option<Section>,
    /// In a continuous strip, the chapter after, once the end of this one nears.
    below: Option<Section>,
    /// How far the strip is scrolled, from the top of everything in it.
    offset: f32,
    /// The page shown in page mode; the first of the two with two pages.
    page: usize,
    window: (f32, f32),
    scale: f32,
    /// Off screen, behind another tab: no page is kept decoded until it's shown again.
    resting: bool,
    settings: Settings,
    /// The series' cover color, which `accent` is made from.
    cover_color: Option<Color>,
    accent: Color,
    resume_page: u32,
    current: Option<usize>,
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
    pointer: Option<gpui::Point<f32>>,
    /// When auto-scroll last moved the strip, while it runs.
    autoscroll: Option<Instant>,
}

pub struct Opening {
    pub series: Series,
    pub source: Arc<dyn Source>,
    pub chapters: Vec<ChapterRef>,
    pub index: usize,
    pub page: u32,
    pub window: (f32, f32),
    /// Device pixels per logical pixel on the window's display.
    pub scale: f32,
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
                label: chapter_label(c).into(),
            })
            .collect();
        let (sec, task) = Section::list(
            o.index,
            o.chapters[o.index].clone(),
            o.source.clone(),
            BASE_WIDTH,
            rt,
        );
        let reader = Reader {
            series: o.series,
            source_id: o.source.id(),
            source: o.source,
            chapters: o.chapters,
            choices,
            sec,
            above: None,
            below: None,
            offset: 0.0,
            page: 0,
            window: o.window,
            scale: o.scale,
            resting: false,
            settings: o.settings,
            cover_color: o.cover_color,
            accent: theme::vivid(o.cover_color),
            resume_page: o.page,
            current: None,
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
        };
        (reader, task)
    }

    pub fn chapter(&self) -> &ChapterRef {
        &self.chapters[self.sec.index]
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

    /// Takes in chapters a newer look-up found after the last one this reader has, when it
    /// lists the rest the same. Any other change waits for the reader to open again, since
    /// what's on screen is found by its place in the list.
    pub fn more_chapters(&mut self, fresh: &[ChapterRef]) {
        let have = self.chapters.len();
        if fresh.len() <= have || fresh[..have] != self.chapters[..] {
            return;
        }
        for (index, c) in fresh.iter().enumerate().skip(have) {
            self.choices.push(ChapterChoice {
                index,
                label: chapter_label(c).into(),
            });
        }
        self.chapters = fresh.to_vec();
    }

    #[cfg(test)]
    pub fn chapter_count(&self) -> usize {
        self.chapters.len()
    }

    pub fn next(&self) -> Option<usize> {
        let next = self.sec.index + 1;
        (next < self.chapters.len()).then_some(next)
    }

    pub fn previous(&self) -> Option<usize> {
        self.sec.index.checked_sub(1)
    }

    fn ready(&self) -> bool {
        self.sec.ready()
    }

    /// Whether chapters follow one another in the strip.
    fn continuous(&self) -> bool {
        self.settings.continuous && self.mode() == Mode::Strip
    }

    /// The break above a chapter's pages in a continuous strip, between it and the one
    /// before.
    fn lead(&self, index: usize) -> f32 {
        if self.continuous() && index > 0 {
            FOOTER_H
        } else {
            0.0
        }
    }

    fn sections(&self) -> impl Iterator<Item = &Section> {
        self.above
            .iter()
            .chain(std::iter::once(&self.sec))
            .chain(self.below.iter())
    }

    fn sections_mut(&mut self) -> impl Iterator<Item = &mut Section> {
        self.above
            .iter_mut()
            .chain(std::iter::once(&mut self.sec))
            .chain(self.below.iter_mut())
    }

    fn section(&self, generation: u64) -> Option<&Section> {
        self.sections().find(|s| s.generation == generation)
    }

    fn section_mut(&mut self, generation: u64) -> Option<&mut Section> {
        self.sections_mut().find(|s| s.generation == generation)
    }

    /// The chapters in the strip, top to bottom, each with where its pages start. The one
    /// above or below joins once its pages are listed.
    fn laid_out(&self) -> Vec<(&Section, f32)> {
        let mut y = 0.0;
        let mut out = Vec::new();
        for s in self.sections() {
            if !s.ready() && s.generation != self.sec.generation {
                continue;
            }
            y += self.lead(s.index);
            out.push((s, y));
            y += s.height();
        }
        out
    }

    /// Where a chapter's pages start in the strip, while it's in it.
    fn top_of(&self, generation: u64) -> Option<f32> {
        self.laid_out()
            .into_iter()
            .find(|(s, _)| s.generation == generation)
            .map(|(_, top)| top)
    }

    /// Where the chapter being read starts in the strip.
    fn base(&self) -> f32 {
        self.top_of(self.sec.generation).unwrap_or(0.0)
    }

    /// Where the last pages in the strip end and the footer starts.
    fn end(&self) -> f32 {
        self.laid_out()
            .last()
            .map_or(0.0, |(s, top)| top + s.height())
    }

    /// How far the strip is scrolled from the top of the chapter being read.
    fn local(&self) -> f32 {
        self.offset - self.base()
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
        crate::settings::look(&self.settings)
    }

    /// Opens a chapter in place of everything shown.
    fn list(&mut self, index: usize, rt: &Handle) -> Task<Msg> {
        let (sec, task) = Section::list(
            index,
            self.chapters[index].clone(),
            self.source.clone(),
            self.page_width(),
            rt,
        );
        self.sec = sec;
        self.above = None;
        self.below = None;
        self.offset = 0.0;
        self.page = 0;
        self.current = None;
        self.transition = None;
        self.zoomed = false;
        self.autoscroll = None;
        task
    }

    /// Takes in a chapter's page list: the one being read, or the one above or below it.
    fn listed(
        &mut self,
        generation: u64,
        result: Result<Arc<Vec<PageRef>>, String>,
        ctx: &Ctx,
        rt: &Handle,
    ) -> (Task<Msg>, Option<String>) {
        let pages = match result {
            Ok(pages) => pages,
            Err(e) => {
                if let Some(s) = self.section_mut(generation) {
                    s.load = Load::Failed(e);
                }
                return (Task::none(), None);
            }
        };
        let gap = if self.settings.gaps { GAP } else { 0.0 };
        let source = self.source.clone();
        if generation == self.sec.generation {
            self.sec.load = Load::Ready;
            let width = self.page_width();
            let start = (self.resume_page as usize).min(pages.len() - 1);
            self.resume_page = 0;
            let fetch = self.sec.listed(pages, start, width, gap, source, rt);
            self.page = self.spread_of(start).start;
            self.offset = self.base() + self.sec.strip.top(start);
            let scroll = self.scroll_to_offset();
            let note = self.track(ctx).err().map(|e| format!("{e:#}"));
            return (Task::batch([fetch, scroll, self.neighbors(rt)]), note);
        }
        let width = self.sec.strip.width();
        let before = self.base();
        if let Some(above) = self.above.as_mut().filter(|s| s.generation == generation) {
            // Read upwards into, so fetched from its last page. Its pages go in above what's
            // on screen, which moves down by as much to stay put.
            let last = pages.len() - 1;
            let fetch = above.listed(pages, last, width, gap, source, rt);
            self.offset += self.base() - before;
            let scroll = self.scroll_to_offset();
            return (Task::batch([fetch, scroll, self.decode_window(rt)]), None);
        }
        if let Some(below) = self.below.as_mut().filter(|s| s.generation == generation) {
            let fetch = below.listed(pages, 0, width, gap, source, rt);
            return (Task::batch([fetch, self.decode_window(rt)]), None);
        }
        (Task::none(), None)
    }

    /// In a continuous strip, starts listing the next chapter as the end of this one nears,
    /// and the one before once the break above the first page shows.
    fn neighbors(&mut self, rt: &Handle) -> Task<Msg> {
        if !self.continuous() || !self.sec.ready() {
            return Task::none();
        }
        let h = self.body().1;
        let width = self.sec.strip.width();
        let mut tasks = Vec::new();
        if let Some(next) = self.next().filter(|_| self.below.is_none())
            && self.offset + 3.0 * h >= self.base() + self.sec.height()
        {
            let (s, task) = Section::list(
                next,
                self.chapters[next].clone(),
                self.source.clone(),
                width,
                rt,
            );
            self.below = Some(s);
            tasks.push(task);
        }
        if let Some(previous) = self.previous().filter(|_| self.above.is_none())
            && self.offset < self.base() - 1.0
        {
            let (s, task) = Section::list(
                previous,
                self.chapters[previous].clone(),
                self.source.clone(),
                width,
                rt,
            );
            self.above = Some(s);
            tasks.push(task);
        }
        Task::batch(tasks)
    }

    /// Takes in where the strip is scrolled to: follows the reading into the chapter above
    /// or below, saves progress, and loads what's coming into view.
    fn scrolled(&mut self, y: f32, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        if self.mode() != Mode::Strip {
            return (Task::none(), None);
        }
        self.offset = y;
        let (follow, mut note) = self.follow(ctx, rt);
        if let Err(e) = self.track(ctx) {
            note = note.or(Some(format!("{e:#}")));
        }
        // Auto-scroll waits at the end for the next chapter while it's listed.
        let waiting = self.below.as_ref().is_some_and(Section::listing);
        if self.offset + self.body().1 >= self.end() - 1.0 && !waiting {
            self.autoscroll = None;
        }
        let tasks = [follow, self.neighbors(rt), self.decode_window(rt)];
        (Task::batch(tasks), note)
    }

    /// In a continuous strip, makes the chapter under the reading line (a third of the way
    /// down, as for the page being read) the one being read. Going on drops the chapter
    /// above the one just finished, and going back the one below.
    fn follow(&mut self, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        if !self.continuous() {
            return (Task::none(), None);
        }
        let line = self.offset + self.body().1 / 3.0;
        let below = self.below.as_ref().and_then(|s| self.top_of(s.generation));
        if below.is_some_and(|top| line >= top) {
            let note = self.mark_read(ctx).err().map(|e| format!("{e:#}"));
            let gone = match &self.above {
                Some(s) if s.ready() => self.lead(s.index) + s.height(),
                _ => 0.0,
            };
            let next = self.below.take().expect("below has a top");
            self.above = Some(std::mem::replace(&mut self.sec, next));
            self.current = None;
            let mut tasks = vec![self.thumbs(rt)];
            if gone > 0.0 {
                self.offset -= gone;
                tasks.push(self.scroll_to_offset());
            }
            return (Task::batch(tasks), note);
        }
        let above = self.above.as_ref().is_some_and(Section::ready);
        if above && line < self.base() - self.lead(self.sec.index) {
            let previous = self.above.take().expect("above is ready");
            self.below = Some(std::mem::replace(&mut self.sec, previous));
            self.current = None;
            return (self.thumbs(rt), None);
        }
        (Task::none(), None)
    }

    /// Handles a message. Returns the follow-up work and a note to show, if any.
    pub fn update(&mut self, msg: Msg, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        let note = |r: anyhow::Result<()>| r.err().map(|e| format!("{e:#}"));
        match msg {
            Msg::Listed(g, _) if self.section(g).is_none() => (Task::none(), None),
            Msg::Fetched(g, i, _) | Msg::Decoded(g, i, _) | Msg::Thumb(g, i, _)
                if self.section(g).is_none_or(|s| i >= s.slots.len()) =>
            {
                (Task::none(), None)
            }
            Msg::Listed(g, result) => self.listed(g, result, ctx, rt),
            Msg::Fetched(g, i, Err(e)) => {
                if let Some(s) = self.section_mut(g) {
                    s.slots[i].error = Some(e);
                }
                (Task::none(), None)
            }
            Msg::Fetched(g, i, Ok((bytes, size))) => {
                let Some(s) = self.section_mut(g) else {
                    return (Task::none(), None);
                };
                s.slots[i].fetched = true;
                s.slots[i].bytes = bytes;
                let undecoded = s.slots[i].shown.is_none();
                let mut tasks = vec![];
                // The header's size stands in until the page is decoded, maybe cropped.
                if undecoded {
                    tasks.push(self.resize_page(g, i, size));
                }
                tasks.push(self.decode_window(rt));
                tasks.push(self.thumbs(rt));
                (Task::batch(tasks), None)
            }
            Msg::Decoded(g, i, result) => {
                if let Some(s) = self.section_mut(g) {
                    s.slots[i].decoding = false;
                }
                let mut tasks = vec![];
                match result {
                    Ok((handle, size, look, max, turns)) => {
                        tasks.push(self.resize_page(g, i, size));
                        let shown = self.window_pages(g).contains(&i);
                        if let Some(s) = self.section_mut(g).filter(|_| shown) {
                            s.slots[i].image = Some(handle);
                            s.slots[i].shown = Some((look, max, turns));
                        }
                    }
                    Err(e) => {
                        if let Some(s) = self.section_mut(g) {
                            s.slots[i].error = Some(e);
                        }
                    }
                }
                // Settings may have changed while it decoded.
                tasks.push(self.decode_window(rt));
                (Task::batch(tasks), None)
            }
            Msg::Thumb(g, i, result) => {
                if let Some(s) = self.section_mut(g) {
                    s.slots[i].thumbing = false;
                    s.slots[i].thumb = result.ok();
                }
                (Task::none(), None)
            }
            Msg::Seek(page) => {
                if self.sec.slots.is_empty() {
                    return (Task::none(), None);
                }
                let page = (page as usize).min(self.sec.slots.len() - 1);
                self.transition = None;
                self.zoomed = false;
                let mut tasks = Vec::new();
                match self.mode() {
                    Mode::Strip => {
                        self.offset = self.base() + self.sec.strip.top(page);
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
            Msg::Scrolled(y) => self.scrolled(y, ctx, rt),
            Msg::Turn(by) => self.turn(by, ctx, rt),
            Msg::Chapter(index) => self.go_to_chapter(index, 0, ctx, rt),
            Msg::ChapterFromEnd(index) => self.go_to_chapter(index, u32::MAX, ctx, rt),
            Msg::Open(index, page) if index == self.sec.index => {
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
                (self.decode_window(rt), None)
            }
            Msg::ToggleFullscreen => {
                self.fullscreen = !self.fullscreen;
                let mode = if self.fullscreen {
                    window::Mode::Fullscreen
                } else {
                    window::Mode::Windowed
                };
                (window::set_mode(mode), None)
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
            Msg::Retry => (self.list(self.sec.index, rt), None),
            Msg::Drag => (window::drag(), None),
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
                // Page mode shows one chapter at a time.
                self.above = None;
                self.below = None;
                self.settings.mode = mode;
                self.transition = None;
                self.zoomed = false;
                self.autoscroll = None;
                match mode {
                    Mode::Pages => self.page = self.spread_of(at).start,
                    Mode::Strip => {
                        self.offset = self.base() + self.sec.strip.top(at);
                        tasks.push(self.scroll_to_offset());
                        tasks.push(self.neighbors(rt));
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
                let gap = if on { GAP } else { 0.0 };
                tasks.push(self.reshape(|strip, offset| strip.set_gap(gap, offset)));
            }
            Setting::Continuous(on) => {
                if on == s.continuous {
                    return (Task::none(), None);
                }
                let local = self.local();
                self.above = None;
                self.below = None;
                self.settings.continuous = on;
                if self.mode() == Mode::Strip && self.ready() {
                    self.offset = (self.base() + local).max(0.0);
                    tasks.push(self.scroll_to_offset());
                    tasks.push(self.neighbors(rt));
                }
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
        let forward = index > self.sec.index;
        let note = if forward {
            self.mark_read(ctx).err().map(|e| format!("{e:#}"))
        } else {
            None
        };
        let index = index.min(self.chapters.len() - 1);
        self.resume_page = page;
        (self.list(index, rt), note)
    }

    /// Turns pages in page mode. Past either end comes the next or previous chapter, or
    /// first the screen between chapters with continuous reading off.
    fn turn(&mut self, by: i32, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        if self.sec.slots.is_empty() || by == 0 {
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
        let continuous = self.settings.continuous;
        if target >= spreads.len() as i64 {
            if let Some(next) = self.next().filter(|_| continuous) {
                let skipped = view::missing(self.chapter(), &self.chapters[next]).map(|n| {
                    let what = if n == 1 {
                        "1 chapter in between isn't".to_string()
                    } else {
                        format!("{n} chapters in between aren't")
                    };
                    format!("{what} on {}", self.source_id.name())
                });
                let (task, note) = self.go_to_chapter(next, 0, ctx, rt);
                return (task, note.or(skipped));
            }
            self.transition = Some(Edge::End);
            let note = self.mark_read(ctx).err().map(|e| format!("{e:#}"));
            return (Task::none(), note);
        }
        if target < 0 {
            if let Some(previous) = self.previous().filter(|_| continuous) {
                return self.go_to_chapter(previous, u32::MAX, ctx, rt);
            }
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

    /// Shown again after something else was. The strip's scroll position is shared by
    /// every tab's reader, so it goes back to where this one's reading is.
    pub fn shown_again(&mut self, rt: &Handle) -> Task<Msg> {
        self.resting = false;
        let decode = self.decode_window(rt);
        if self.mode() != Mode::Strip {
            return decode;
        }
        Task::batch([decode, self.scroll_to_offset()])
    }

    /// macOS took the pixels of some decoded pages or thumbnails: makes them again.
    pub fn purged(&mut self, rt: &Handle) -> Task<Msg> {
        if self.resting {
            return Task::none();
        }
        Task::batch([self.decode_window(rt), self.thumbs(rt)])
    }

    /// Off screen now: lets go of the decoded pages, which are most of a reader's memory.
    pub fn rest(&mut self) {
        if self.resting {
            return;
        }
        self.resting = true;
        for slot in self.sections_mut().flat_map(|s| &mut s.slots) {
            slot.image = None;
            slot.shown = None;
        }
    }

    /// Takes in the scale of the display the window is on.
    pub fn set_scale(&mut self, scale: f32, rt: &Handle) -> Task<Msg> {
        self.scale = scale;
        self.decode_window(rt)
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
        if (width - self.sec.strip.width()).abs() < 0.5 {
            return Task::none();
        }
        self.reshape(|strip, offset| strip.set_width(width, offset))
    }

    /// Changes every chapter's strip with `change`, which takes and returns the offset into
    /// the strip to keep at the top of the view.
    fn reshape(&mut self, change: impl Fn(&mut Strip, f32) -> f32) -> Task<Msg> {
        // The chapter whose pages, or the break above them, the top of the view is in.
        let anchor = self
            .laid_out()
            .into_iter()
            .rev()
            .find(|(s, top)| top - self.lead(s.index) <= self.offset)
            .map(|(s, top)| (s.generation, self.offset - top));
        let mut kept = None;
        for s in self.sections_mut() {
            match anchor {
                Some((g, into)) if g == s.generation && into >= 0.0 => {
                    kept = Some(change(&mut s.strip, into));
                }
                _ => {
                    change(&mut s.strip, 0.0);
                }
            }
        }
        if let Some((g, into)) = anchor {
            self.offset = self.top_of(g).unwrap_or(0.0) + kept.unwrap_or(into);
        }
        self.scroll_to_offset()
    }

    /// Records a page's size; keeps what's on screen still when a page above it changes.
    fn resize_page(&mut self, generation: u64, i: usize, size: (u32, u32)) -> Task<Msg> {
        let top = self.top_of(generation);
        let offset = self.offset - top.unwrap_or(0.0);
        let Some(s) = self.section_mut(generation) else {
            return Task::none();
        };
        let delta = s.strip.set_size(i, size, offset);
        if delta == 0.0 || self.mode() != Mode::Strip || top.is_none() {
            return Task::none();
        }
        self.offset += delta;
        self.scroll_to_offset()
    }

    /// Scrolls the strip or the page by `dy`. The strip then says where it got to, as a
    /// wheel turn does: a scroll from here doesn't report on its own.
    pub fn scroll_by(&self, dy: f32) -> Task<Msg> {
        let by = AbsoluteOffset { x: 0.0, y: dy };
        match self.mode() {
            Mode::Strip => Task::op(Op::ScrollBy(STRIP_ID.into(), by), |_| {
                Some(Msg::Scrolled(crate::ui::scroll::offset(STRIP_ID).1))
            }),
            Mode::Pages => operation::scroll_by(PAGE_ID, by),
        }
    }

    pub fn viewport_height(&self) -> f32 {
        self.body().1
    }

    /// How far the strip is scrolled, for tests that scroll a simulated one to match.
    #[cfg(test)]
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// The pages shown together in page mode: one, or two with two pages on.
    fn spreads(&self) -> Vec<std::ops::Range<usize>> {
        if self.settings.two_pages {
            self.sec.strip.spreads()
        } else {
            (0..self.sec.slots.len()).map(|i| i..i + 1).collect()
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
            Mode::Strip => self.sec.strip.current(self.local(), self.body().1),
            Mode::Pages => self.page,
        }
    }

    /// A chapter's pages worth keeping decoded.
    fn window_pages(&self, generation: u64) -> Range<usize> {
        if self.resting {
            return 0..0;
        }
        match self.mode() {
            Mode::Strip => {
                let (Some(s), Some(top)) = (self.section(generation), self.top_of(generation))
                else {
                    return 0..0;
                };
                s.strip.window(self.offset - top, self.body().1)
            }
            Mode::Pages if generation == self.sec.generation => {
                let spread = self.spread_of(self.page);
                spread.start.saturating_sub(1)..(spread.end + 2).min(self.sec.slots.len())
            }
            Mode::Pages => 0..0,
        }
    }

    /// The widest a decoded page needs to be, in pixels.
    fn decode_width(&self) -> u32 {
        let points = match (self.mode(), self.settings.fit) {
            (Mode::Strip, _) => self.sec.strip.width(),
            (Mode::Pages, Fit::Original) => return u32::MAX,
            (Mode::Pages, _) => self.body().0,
        };
        (points * self.pixel_scale()) as u32
    }

    /// Device pixels a decoded page gets per logical pixel it's shown at.
    fn pixel_scale(&self) -> f32 {
        self.scale.clamp(1.0, MAX_SCALE)
    }

    /// Quarter turns the pages are shown at: only in page mode.
    fn turns(&self) -> u8 {
        match self.mode() {
            Mode::Pages => self.rotation,
            Mode::Strip => 0,
        }
    }

    /// Decodes the pages near what's on screen in every chapter shown, and drops the rest.
    fn decode_window(&mut self, rt: &Handle) -> Task<Msg> {
        let max_width = self.decode_width();
        let look = self.look();
        let turns = self.turns();
        let windows: Vec<Range<usize>> = self
            .sections()
            .map(|s| self.window_pages(s.generation))
            .collect();
        let source = self.source.clone();
        let tasks: Vec<Task<Msg>> = self
            .sections_mut()
            .zip(windows)
            .map(|(s, window)| s.decode(window, max_width, look, turns, &source, rt))
            .collect();
        Task::batch(tasks)
    }

    /// Makes the missing thumbnails of the chapter's fetched pages, while they show.
    fn thumbs(&mut self, rt: &Handle) -> Task<Msg> {
        if !self.settings.thumbnails {
            return Task::none();
        }
        let source = self.source.clone();
        let width = (THUMB_W * self.pixel_scale()) as u32;
        self.sec.thumbs(width, &source, rt)
    }

    /// Writes the page on screen to the series' download folder.
    fn save_page(&self, rt: &Handle) -> Task<Msg> {
        let page = self.current_page();
        if !self.sec.slots.get(page).is_some_and(|s| s.fetched) {
            return Task::done(Msg::Saved(Err("the page hasn't loaded yet".into())));
        }
        let bytes = self.sec.bytes(page, &self.source);
        let dir = self.saved_pages.clone();
        let name = format!("Chapter {} page {}", self.chapter().number, page + 1);
        let job = rt.spawn(async move {
            let bytes = bytes.await?;
            let ext = ::image::guess_format(&bytes)
                .ok()
                .and_then(|f| f.extensions_str().first().copied())
                .unwrap_or("jpg");
            let path = dir.join(format!("{name}.{ext}"));
            let saved = async {
                tokio::fs::create_dir_all(&dir).await?;
                tokio::fs::write(&path, bytes.as_slice()).await
            };
            saved.await.map_err(|e| e.to_string())?;
            Ok(path.display().to_string())
        });
        Task::perform(job, |r| {
            Msg::Saved(r.unwrap_or_else(|e| Err(e.to_string())))
        })
    }

    /// Saves the page being read, and marks the chapter read once its end is on screen.
    fn track(&mut self, ctx: &Ctx) -> anyhow::Result<()> {
        if self.sec.slots.is_empty() {
            return Ok(());
        }
        let page = self.current_page();
        if self.current != Some(page) {
            self.current = Some(page);
            let total = self.sec.slots.len() as u32;
            let number = self.chapter().number;
            ctx.db
                .save_page(self.series.id, number, &self.source_id, page as u32, total)?;
        }
        let at_end = match self.mode() {
            Mode::Strip => self.sec.strip.at_end(self.local(), self.body().1),
            Mode::Pages => self.spread_of(page).end == self.sec.slots.len(),
        };
        if at_end {
            self.mark_read(ctx)?;
        }
        Ok(())
    }

    fn mark_read(&mut self, ctx: &Ctx) -> anyhow::Result<()> {
        if self.sec.marked_read || self.sec.slots.is_empty() {
            return Ok(());
        }
        self.sec.marked_read = true;
        ctx.db
            .set_read(self.series.id, self.chapter().number, true)?;
        ctx.tracked_read(self.series.id)
    }

    /// Whether a page of a chapter, by its index, is bookmarked.
    fn bookmarked(&self, index: usize, page: usize) -> bool {
        let chapter = self.chapters[index].number.to_string();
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

/// Fetches a page for its size. One that was downloaded is kept, in `file` when there is one.
async fn fetch_page(
    source: &dyn Source,
    page: &PageRef,
    file: Option<PathBuf>,
) -> Result<Fetched, String> {
    let bytes = source
        .fetch_page(page)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let size = page_size(&bytes)?;
    if hon_core::local::on_disk(page) {
        return Ok((None, size));
    }
    let kept = match file {
        Some(file) if write_whole(&file, &bytes).await.is_ok() => Kept::File(file),
        _ => Kept::Memory(Arc::new(bytes)),
    };
    Ok((Some(kept), size))
}

/// Writes `file` so that reading it never gets half a page: under another name first.
pub async fn write_whole(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let part = file.with_extension("part");
    tokio::fs::write(&part, bytes).await?;
    tokio::fs::rename(&part, file).await
}

/// Decodes a page with `look`, scaled down to `max_width` when it's wider, and turned
/// `turns` quarter turns clockwise. The size is the page's before turning.
fn decode(bytes: &[u8], max_width: u32, look: Look, turns: u8) -> anyhow::Result<Decoded> {
    let rgba = look::render(bytes, max_width, look)?;
    let size = rgba.dimensions();
    let rgba = match turns % 4 {
        1 => ::image::imageops::rotate90(&rgba),
        2 => ::image::imageops::rotate180(&rgba),
        3 => ::image::imageops::rotate270(&rgba),
        _ => rgba,
    };
    let (w, h) = rgba.dimensions();
    Ok((
        Picture::from_rgba(w, h, rgba.into_raw()),
        size,
        look,
        max_width,
        turns,
    ))
}

/// A page's size from its header, without decoding it.
pub fn page_size(bytes: &[u8]) -> Result<(u32, u32), String> {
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

    fn ctx() -> Ctx {
        Ctx {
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
                text_width: 76,
            },
            tracking: None,
        }
    }

    /// A reader of chapters 1 to `chapters`, opened at the one at `index`.
    fn open(rt: &tokio::runtime::Runtime, chapters: usize, index: usize, mode: Mode) -> Reader {
        let source: Arc<dyn Source> = Arc::new(LocalSource::new(Vec::new()));
        let chapters = (1..=chapters)
            .map(|n| ChapterRef {
                source: source.id(),
                id: format!("c{n}"),
                number: hon_core::model::ChapterNo::parse(&n.to_string()).unwrap(),
                title: None,
                published: None,
            })
            .collect();
        let opening = Opening {
            series: Series {
                id: 1,
                title: "T".into(),
            },
            chapters,
            source,
            index,
            page: 0,
            window: (800.0, 900.0),
            scale: 2.0,
            settings: Settings {
                mode,
                ..Settings::default()
            },
            cover_color: None,
            bookmarks: Vec::new(),
            saved_pages: PathBuf::new(),
        };
        Reader::open(rt.handle(), opening).0
    }

    fn pages(n: usize) -> Result<Arc<Vec<PageRef>>, String> {
        Ok(Arc::new(
            (0..n)
                .map(|i| PageRef {
                    url: format!("p{i}"),
                })
                .collect(),
        ))
    }

    fn list(r: &mut Reader, generation: u64, n: usize, ctx: &Ctx, rt: &tokio::runtime::Runtime) {
        let _ = r.update(Msg::Listed(generation, pages(n)), ctx, rt.handle());
    }

    /// Lists the chapter being read.
    fn list_open(r: &mut Reader, n: usize, ctx: &Ctx, rt: &tokio::runtime::Runtime) {
        let generation = r.sec.generation;
        list(r, generation, n, ctx, rt);
    }

    #[test]
    fn a_replaced_readers_late_results_are_dropped() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let old = open(&rt, 1, 0, Mode::Strip);
        let mut new = open(&rt, 1, 0, Mode::Strip);
        assert_ne!(old.sec.generation, new.sec.generation);

        let ctx = ctx();
        // Listing, so no slots yet: a late thumbnail for page 5 used to index past them.
        for g in [old.sec.generation, new.sec.generation] {
            let _ = new.update(Msg::Thumb(g, 5, Err("x".into())), &ctx, rt.handle());
            let _ = new.update(Msg::Decoded(g, 5, Err("x".into())), &ctx, rt.handle());
        }
        assert!(matches!(new.sec.load, Load::Listing));
    }

    /// A source of downloaded pages: every page is the same PNG.
    struct Online;

    #[async_trait::async_trait]
    impl Source for Online {
        fn id(&self) -> SourceId {
            SourceId::new("web", "Web")
        }

        async fn search(&self, _: &str) -> anyhow::Result<Vec<hon_core::model::MangaRef>> {
            Ok(Vec::new())
        }

        async fn chapters(&self, _: &hon_core::model::MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
            Ok(Vec::new())
        }

        async fn pages(&self, _: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
            Ok(Vec::new())
        }

        async fn fetch_page(&self, _: &PageRef) -> anyhow::Result<Vec<u8>> {
            Ok(hon_core::download::test_images::png())
        }
    }

    #[tokio::test]
    async fn a_downloaded_page_waits_in_a_file_that_goes_with_its_chapter() {
        let source: Arc<dyn Source> = Arc::new(Online);
        let chapter = ChapterRef {
            source: source.id(),
            id: "c1".into(),
            number: hon_core::model::ChapterNo::parse("1").unwrap(),
            title: None,
            published: None,
        };
        let rt = Handle::current();
        let (mut section, _) = Section::list(0, chapter, source.clone(), BASE_WIDTH, &rt);
        let page = PageRef {
            url: "https://web/1.png".into(),
        };
        let pages = Arc::new(vec![page.clone()]);
        let _ = section.listed(pages, 0, BASE_WIDTH, 0.0, source.clone(), &rt);
        let dir = section.kept.as_ref().unwrap().path().to_path_buf();

        // The chapter fetches its pages into the folder on its own.
        let png = hon_core::download::test_images::png();
        let own = dir.join("0");
        while tokio::fs::read(&own).await.ok().as_ref() != Some(&png) {
            tokio::task::yield_now().await;
        }

        let (kept, _) = fetch_page(source.as_ref(), &page, Some(dir.join("again")))
            .await
            .unwrap();
        assert!(matches!(&kept, Some(Kept::File(file)) if file.starts_with(&dir)));
        section.slots[0].bytes = kept;
        let bytes = section.bytes(0, &source).await.unwrap();
        assert_eq!(*bytes, png);

        drop(section);
        assert!(!dir.exists(), "the chapter's pages are deleted with it");

        // Nowhere to write it: the page stays in memory rather than failing.
        let (kept, _) = fetch_page(source.as_ref(), &page, Some(dir.join("0")))
            .await
            .unwrap();
        assert!(matches!(kept, Some(Kept::Memory(_))));
    }

    /// Hands the reader a decoded first page of the chapter being read.
    fn decode_first(r: &mut Reader, ctx: &Ctx, rt: &tokio::runtime::Runtime) {
        let g = r.sec.generation;
        let handle = Picture::from_rgba(1, 1, vec![0; 4]);
        let decoded = (handle, (800, 1000), r.look(), r.decode_width(), 0);
        let _ = r.update(Msg::Decoded(g, 0, Ok(decoded)), ctx, rt.handle());
    }

    #[test]
    fn a_reader_off_screen_keeps_no_decoded_pages_until_its_shown_again() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = ctx();
        for mode in [Mode::Strip, Mode::Pages] {
            let mut r = open(&rt, 1, 0, mode);
            list_open(&mut r, 3, &ctx, &rt);
            decode_first(&mut r, &ctx, &rt);
            assert!(r.sec.slots[0].image.is_some());

            r.rest();
            assert!(r.sec.slots[0].image.is_none(), "let go of when hidden");
            decode_first(&mut r, &ctx, &rt);
            assert!(r.sec.slots[0].image.is_none(), "a late decode isn't kept");

            let _ = r.shown_again(rt.handle());
            decode_first(&mut r, &ctx, &rt);
            assert!(r.sec.slots[0].image.is_some(), "decoded again once shown");
        }
    }

    #[test]
    fn a_page_whose_pixels_were_purged_is_decoded_again() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = ctx();
        let mut r = open(&rt, 1, 0, Mode::Strip);
        list_open(&mut r, 3, &ctx, &rt);
        r.sec.slots[0].fetched = true;
        decode_first(&mut r, &ctx, &rt);
        assert!(!r.sec.slots[0].decoding, "decoded as it should be");
        let _ = r.purged(rt.handle());
        assert!(!r.sec.slots[0].decoding, "nothing to make again");

        r.sec.slots[0].image.as_ref().unwrap().found_purged();
        let _ = r.purged(rt.handle());
        assert!(r.sec.slots[0].decoding, "a purged page is decoded again");
    }

    #[test]
    fn pages_decode_for_the_displays_scale_up_to_the_cap() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut r = open(&rt, 1, 0, Mode::Strip);
        let width = r.sec.strip.width();
        for (scale, pixels) in [(1.0, width), (1.5, width * 1.5), (3.0, width * MAX_SCALE)] {
            let _ = r.set_scale(scale, rt.handle());
            assert_eq!(r.decode_width(), pixels as u32, "at scale {scale}");
        }
    }

    #[test]
    fn the_strip_scrolls_on_into_the_next_chapter_and_back() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = ctx();
        let mut r = open(&rt, 3, 1, Mode::Strip);
        list_open(&mut r, 3, &ctx, &rt);
        let h = r.body().1;
        let page = r.sec.strip.height(0);

        // Chapter 2 opens at its first page, the break to chapter 1 just above the view.
        assert_eq!(r.base(), FOOTER_H);
        assert_eq!(r.offset, FOOTER_H);
        assert!(r.above.is_none() && r.below.is_none(), "nothing near yet");

        // Nearing the end lists chapter 3 under the break after chapter 2.
        let _ = r.scrolled(r.base() + 3.0 * page - 2.0 * h, &ctx, rt.handle());
        let below = r.below.as_ref().expect("chapter 3 is listing").generation;
        assert!(r.top_of(below).is_none(), "not in the strip until listed");
        list(&mut r, below, 2, &ctx, &rt);
        let next_top = r.top_of(below).unwrap();
        assert_eq!(next_top, FOOTER_H + 3.0 * page + FOOTER_H);

        // The reading line a third of the way down crossing into chapter 3 makes it the
        // one being read, with chapter 2 kept above; chapter 2 counts as read.
        let _ = r.scrolled(next_top - h / 3.0 + 1.0, &ctx, rt.handle());
        assert_eq!(r.chapter().number.to_string(), "3");
        assert_eq!(r.above.as_ref().map(|s| s.index), Some(1));
        assert!(r.above.as_ref().unwrap().marked_read);
        assert_eq!(
            r.base(),
            next_top,
            "nothing above was dropped, so nothing moved"
        );

        // Scrolling back up into chapter 2's pages goes back to it.
        let _ = r.scrolled(FOOTER_H + 3.0 * page - h, &ctx, rt.handle());
        assert_eq!(r.chapter().number.to_string(), "2");
        assert_eq!(r.below.as_ref().map(|s| s.index), Some(2));

        // Into the break above chapter 2 lists chapter 1; its pages go in above, and the
        // view moves down by as much to stay on the same spot.
        let _ = r.scrolled(FOOTER_H / 2.0, &ctx, rt.handle());
        let above = r.above.as_ref().expect("chapter 1 is listing").generation;
        list(&mut r, above, 2, &ctx, &rt);
        assert_eq!(
            r.top_of(above),
            Some(0.0),
            "chapter 1 has no break above it"
        );
        assert_eq!(r.offset, FOOTER_H / 2.0 + 2.0 * page);
        assert_eq!(r.base(), 2.0 * page + FOOTER_H);

        // Going on to chapter 3 again drops chapter 1, and the view moves up by its height.
        let next_top = r.top_of(below).unwrap();
        let _ = r.scrolled(next_top, &ctx, rt.handle());
        assert_eq!(r.chapter().number.to_string(), "3");
        assert!(r.section(above).is_none());
        assert_eq!(r.offset, next_top - 2.0 * page);
        assert_eq!(r.base(), FOOTER_H + 3.0 * page + FOOTER_H);
    }

    #[test]
    fn turning_it_off_stops_at_the_end_of_the_chapter() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = ctx();
        let mut r = open(&rt, 3, 1, Mode::Strip);
        list_open(&mut r, 3, &ctx, &rt);
        let page = r.sec.strip.height(0);
        let _ = r.scrolled(r.base() + page, &ctx, rt.handle());
        let _ = r.update(Msg::Set(Setting::Continuous(false)), &ctx, rt.handle());
        assert_eq!(r.base(), 0.0, "no break above the first page");
        assert_eq!(r.offset, page, "still on the same spot");
        let _ = r.scrolled(3.0 * page, &ctx, rt.handle());
        assert!(r.below.is_none(), "the next chapter isn't loaded");
    }

    #[test]
    fn page_mode_turns_straight_into_the_next_and_previous_chapter() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = ctx();
        let mut r = open(&rt, 3, 1, Mode::Pages);
        list_open(&mut r, 2, &ctx, &rt);
        let _ = r.update(Msg::Turn(1), &ctx, rt.handle());
        assert_eq!(r.page, 1);
        let _ = r.update(Msg::Turn(1), &ctx, rt.handle());
        assert_eq!(r.chapter().number.to_string(), "3");
        assert!(r.transition.is_none());
        assert!(
            r.above.is_none() && r.below.is_none(),
            "one chapter at a time"
        );

        list_open(&mut r, 2, &ctx, &rt);
        let _ = r.update(Msg::Turn(-1), &ctx, rt.handle());
        assert_eq!(r.chapter().number.to_string(), "2");
        list_open(&mut r, 2, &ctx, &rt);
        assert_eq!(r.page, 1, "back in at the last page");

        // With it off, the screen between chapters comes first.
        let _ = r.update(Msg::Set(Setting::Continuous(false)), &ctx, rt.handle());
        let _ = r.update(Msg::Turn(1), &ctx, rt.handle());
        assert_eq!(r.transition, Some(Edge::End));
        assert_eq!(r.chapter().number.to_string(), "2");
    }
}
