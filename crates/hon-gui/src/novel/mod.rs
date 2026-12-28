//! The novel reader: a chapter's text as one long column or in pages, in the font and size
//! you like. It saves how far you are as you read, goes on into the next chapter, finds
//! words, keeps bookmarks, scrolls by itself and reads aloud.
//!
//! A place is a part of a chapter: its title is part 0 and its blocks come after. The
//! column is a gpui `list` over the parts of up to three chapters in a row: the one being
//! read, the one before and the one after. Pages show one chapter, cut up when they're drawn
//! ([`layout::paginate`]), since only then is it known how lines wrap.

mod layout;
#[cfg(test)]
mod tests;
mod view;

pub use layout::fonts_changed;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use futures::{SinkExt, StreamExt};
use gpui::{ListAlignment, ListOffset, ListState, SharedString, px};
use hon::commands::Ctx;
use hon_core::db::{Progress, Series, resume_paragraph};
use hon_core::model::{ChapterNo, ChapterRef, PageRef, SourceId, normalize_title};
use hon_core::novels::chapter_name;
use hon_core::sources::Source;
use hon_core::text::{Block, ChapterText, Found, minutes};
use tokio::runtime::Handle;

use crate::reader::kept::{ChapterDir, chapter_dir};
use crate::reader::{BAR_H, BOTTOM_H, LINE_H, page_size, write_whole};
use crate::settings::{Bookmark, Mode, TextSettings, toggle_bookmark};
use crate::speech::{self, Event, Voice};
use crate::task::{AbortOnDrop, Task, widget, window};
use crate::theme::{self, Color};
use crate::ui::Picture;
use crate::ui::keyboard::{Key, Modifiers, Named};

pub const FIND_INPUT: &str = "text-find";
/// The next chapter is fetched once this few words are left of the one being read.
const NEXT_AT: usize = 1500;
/// Text kept laid out above and below what's on screen, so keys that scroll a screen know
/// how tall it is.
const OVERDRAW: f32 = 2400.0;

#[derive(Debug, Clone)]
pub enum Msg {
    Loaded(u64, Result<Arc<Text>, String>),
    /// A picture in a chapter's text, by its block.
    Image(u64, usize, Result<(Picture, (u32, u32)), String>),
    /// The column was scrolled or laid out anew: the reader looks at where it is.
    Moved,
    /// Pages were cut up anew.
    Laid,
    /// Scrolled up at the very top: the chapter before comes in above.
    Above,
    /// Turns this many times forward, or back when negative.
    Turn(i32),
    /// Scrolls the column this many points.
    By(f32),
    /// Scrolls or turns a screen forward or back.
    Screen(bool),
    /// Goes to a share of the chapter's words.
    Seek(f32),
    Chapter(usize),
    ChapterFromEnd(usize),
    /// Opens a chapter at a block, as a bookmark does.
    Open(usize, u32),
    /// A click this far across the text, 0 to 1.
    Click(f32),
    Set(Box<TextSettings>),
    ToggleBars,
    ToggleFullscreen,
    TogglePanel,
    Side(Option<Side>),
    ToggleBookmark,
    ToggleAutoScroll,
    Frame(Instant),
    Retry,
    OpenFind,
    Find(String),
    StepFind(i32),
    CloseFind,
    /// Starts reading aloud from here, or pauses it and goes on.
    ToggleSpeech,
    StopSpeech,
    /// Goes this many paragraphs on or back.
    SkipSpeech(i32),
    Speech(u64, Event),
    Voices(Vec<String>),
    Close,
    Drag,
}

/// What the panel on the left lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Contents,
    Bookmarks,
}

/// A chapter's text, and how many words come before each of its blocks.
#[derive(Debug)]
pub struct Text {
    text: ChapterText,
    /// One longer than the blocks: the last is the whole chapter's.
    words: Vec<usize>,
    /// Headings at the start that only say the chapter's name, which the title says already.
    repeated: usize,
}

impl Text {
    fn new(text: ChapterText, chapter: &ChapterRef) -> Text {
        let mut words = vec![0];
        for b in &text.blocks {
            let so_far = words[words.len() - 1];
            words.push(so_far + b.text().split_whitespace().count());
        }
        let name = normalize_title(&format!(
            "chapter {} {}",
            chapter.number.value(),
            chapter.title.as_deref().unwrap_or("")
        ));
        let says_name = |b: &&Block| {
            let Block::Heading { .. } = b else {
                return false;
            };
            let heading = normalize_title(&b.text());
            !heading.is_empty() && name.contains(&heading)
        };
        let repeated = text.blocks.iter().take_while(says_name).count();
        let repeated = if repeated == text.blocks.len() {
            0
        } else {
            repeated
        };
        Text {
            text,
            words,
            repeated,
        }
    }

    fn blocks(&self) -> &[Block] {
        &self.text.blocks
    }

    fn total(&self) -> usize {
        self.words[self.words.len() - 1]
    }
}

enum Load {
    Loading,
    Ready(Arc<Text>),
    Failed(String),
}

enum Art {
    Here(Picture, (u32, u32)),
    Failed(String),
}

/// One chapter's text.
struct Section {
    /// The chapter, as an index into the reader's chapters.
    index: usize,
    /// Unique to this load, so late results of a section that's gone are dropped.
    generation: u64,
    load: Load,
    images: HashMap<usize, Art>,
    marked_read: bool,
    /// Where its pictures are, deleted with the section.
    _kept: Option<ChapterDir>,
    _fetch: Option<AbortOnDrop>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

impl Section {
    fn load(
        index: usize,
        chapter: ChapterRef,
        source: Arc<dyn Source>,
        rt: &Handle,
    ) -> (Section, Task<Msg>) {
        let generation = NEXT.fetch_add(1, Ordering::Relaxed);
        let job = rt.spawn(async move {
            let text = source.text(&chapter).await?;
            anyhow::ensure!(!text.blocks.is_empty(), "the source gave no text");
            anyhow::Ok(Arc::new(Text::new(text, &chapter)))
        });
        let task = Task::perform(job, move |r| {
            let r = match r {
                Ok(r) => r.map_err(|e| format!("{e:#}")),
                Err(e) => Err(e.to_string()),
            };
            Msg::Loaded(generation, r)
        });
        let section = Section {
            index,
            generation,
            load: Load::Loading,
            images: HashMap::new(),
            marked_read: false,
            _kept: None,
            _fetch: None,
        };
        (section, task)
    }

    fn text(&self) -> Option<&Arc<Text>> {
        match &self.load {
            Load::Ready(text) => Some(text),
            _ => None,
        }
    }

    /// Its title and its blocks, or its title and why there are none.
    fn parts(&self) -> usize {
        1 + self.text().map_or(1, |t| t.blocks().len())
    }

    /// Fetches the pictures in the text, two at a time.
    fn fetch_images(&mut self, source: &Arc<dyn Source>, rt: &Handle) -> Task<Msg> {
        let Load::Ready(text) = &self.load else {
            return Task::none();
        };
        let wanted: Vec<(usize, PageRef)> = text
            .blocks()
            .iter()
            .enumerate()
            .filter_map(|(i, b)| match b {
                Block::Image { page, .. } => Some((i, page.clone())),
                _ => None,
            })
            .collect();
        if wanted.is_empty() {
            return Task::none();
        }
        let generation = self.generation;
        self._kept = chapter_dir();
        let dir = self._kept.as_ref().map(|d| d.path().to_path_buf());
        let source = source.clone();
        let (mut tx, rx) = futures::channel::mpsc::channel(2);
        rt.spawn(async move {
            let mut images = futures::stream::iter(wanted)
                .map(|(i, page)| {
                    let source = source.clone();
                    let file = dir.as_ref().map(|d| d.join(i.to_string()));
                    async move { (i, image(source.as_ref(), &page, file).await) }
                })
                .buffered(2);
            while let Some(image) = images.next().await {
                if tx.send(image).await.is_err() {
                    return;
                }
            }
        });
        let (task, handle) = Task::run(rx, move |(i, r)| Msg::Image(generation, i, r)).abortable();
        self._fetch = Some(handle.abort_on_drop());
        task
    }
}

/// A picture in the text, in `file` so its bytes don't sit in memory.
async fn image(
    source: &dyn Source,
    page: &PageRef,
    file: Option<std::path::PathBuf>,
) -> Result<(Picture, (u32, u32)), String> {
    let bytes = source
        .fetch_page(page)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let size = page_size(&bytes)?;
    let picture = match file {
        Some(file) if write_whole(&file, &bytes).await.is_ok() => Picture::from_path(&file),
        _ => Picture::from_bytes(bytes),
    };
    Ok((picture, size))
}

/// Where in a chapter reading is.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Spot {
    /// 0 is the title; past the end is the last page.
    part: usize,
    /// In pages, the first line of the part that's shown.
    line: usize,
    /// In the column, the share of the part scrolled past.
    into: f32,
}

impl Spot {
    fn part(part: usize) -> Spot {
        Spot {
            part,
            ..Spot::default()
        }
    }
}

/// Where to go once the chapter is there.
#[derive(Debug, Clone)]
enum Land {
    Block(u32),
    /// Where reading stopped, maybe on a source that splits the text differently.
    Resume(Progress),
    End,
}

struct Search {
    query: String,
    hits: Vec<Found>,
    at: usize,
    /// The chapter the hits are in.
    generation: u64,
}

struct Speaking {
    /// Tells its events from those of one stopped before.
    run: u64,
    /// The chapter it's in, and the part.
    generation: u64,
    part: usize,
    paused: bool,
    /// At the end of a chapter with the next still loading.
    waiting: bool,
    _task: Option<AbortOnDrop>,
}

pub struct Opening {
    pub tab: u64,
    pub series: Series,
    pub source: Arc<dyn Source>,
    pub chapters: Vec<ChapterRef>,
    pub index: usize,
    /// The block to open at.
    pub block: u32,
    /// How far the chapter was read, when that's where it's opened.
    pub progress: Option<Progress>,
    pub window: (f32, f32),
    pub settings: TextSettings,
    pub cover_color: Option<Color>,
    pub bookmarks: Vec<Bookmark>,
    /// The chapters read already.
    pub read: HashSet<ChapterNo>,
}

pub struct TextReader {
    pub series: Series,
    tab: u64,
    pub source_id: SourceId,
    source: Arc<dyn Source>,
    chapters: Vec<ChapterRef>,
    labels: Vec<SharedString>,
    /// The chapter being read, with the ones around it in the column. In order, no gaps.
    sections: Vec<Section>,
    /// The one of `sections` being read.
    at: usize,
    /// The chapter before, on its way; it joins `sections` once its text is there.
    above: Option<Section>,
    spot: Spot,
    land: Option<Land>,
    at_end: bool,
    /// The block last saved, and its chapter.
    saved: Option<(u64, usize)>,
    list: ListState,
    /// Whether the column was drawn since its parts last changed: only then does the list
    /// know how tall they are.
    measured: Rc<Cell<bool>>,
    /// Where the column was when the reader last looked.
    seen: Rc<Cell<Seen>>,
    pages: Rc<RefCell<Option<view::Laid>>>,
    /// Counts the pictures that came in, which move lines from page to page.
    images: u32,
    settings: TextSettings,
    cover_color: Option<Color>,
    accent: Color,
    window: (f32, f32),
    bookmarks: Vec<Bookmark>,
    read: HashSet<ChapterNo>,
    bars: bool,
    panel: bool,
    side: Option<Side>,
    fullscreen: bool,
    search: Option<Search>,
    /// When auto-scroll last moved the column, while it runs.
    autoscroll: Option<Instant>,
    speaking: Option<Speaking>,
    voices: Option<Vec<String>>,
}

/// The column's top part and how far into it, how many parts there are, and its height.
type Seen = (usize, f32, usize, f32);

impl TextReader {
    pub fn open(rt: &Handle, o: Opening) -> (TextReader, Task<Msg>) {
        let (section, task) =
            Section::load(o.index, o.chapters[o.index].clone(), o.source.clone(), rt);
        let labels = o.chapters.iter().map(label).collect();
        let resumes = o
            .progress
            .filter(|p| !p.read && p.last_page == Some(o.block));
        let land = match resumes {
            Some(p) => Land::Resume(p),
            None => Land::Block(o.block),
        };
        let reader = TextReader {
            series: o.series,
            tab: o.tab,
            source_id: o.source.id(),
            source: o.source,
            chapters: o.chapters,
            labels,
            sections: vec![section],
            at: 0,
            above: None,
            spot: Spot::default(),
            land: Some(land),
            at_end: false,
            saved: None,
            list: ListState::new(3, ListAlignment::Top, px(OVERDRAW)),
            measured: Rc::default(),
            seen: Rc::new(Cell::new((usize::MAX, 0.0, 0, 0.0))),
            pages: Rc::default(),
            images: 0,
            settings: o.settings.clamped(),
            cover_color: o.cover_color,
            accent: theme::vivid(o.cover_color),
            window: o.window,
            bookmarks: o.bookmarks,
            read: o.read,
            bars: true,
            panel: false,
            side: None,
            fullscreen: false,
            search: None,
            autoscroll: None,
            speaking: None,
            voices: None,
        };
        (reader, task)
    }

    fn sec(&self) -> &Section {
        &self.sections[self.at]
    }

    pub fn chapter(&self) -> &ChapterRef {
        &self.chapters[self.sec().index]
    }

    pub fn settings(&self) -> &TextSettings {
        &self.settings
    }

    pub fn bookmarks(&self) -> &[Bookmark] {
        &self.bookmarks
    }

    pub fn recolor(&mut self) {
        self.accent = theme::vivid(self.cover_color);
    }

    pub fn autoscrolling(&self) -> bool {
        self.autoscroll.is_some()
    }

    pub fn fullscreen(&self) -> bool {
        self.fullscreen
    }

    pub fn set_fullscreen(&mut self, on: bool) {
        self.fullscreen = on;
    }

    /// Bars hidden or full screen: nothing but the text should show.
    pub fn immersive(&self) -> bool {
        !self.bars || self.fullscreen
    }

    /// Off screen, behind another tab. Reading aloud goes on.
    pub fn rest(&mut self) {
        self.autoscroll = None;
    }

    pub fn set_window(&mut self, window: (f32, f32)) {
        self.window = window;
    }

    /// Takes in chapters a newer look-up found after the last one this reader has, when it
    /// lists the rest the same.
    pub fn more_chapters(&mut self, fresh: &[ChapterRef]) {
        let have = self.chapters.len();
        if fresh.len() <= have || fresh[..have] != self.chapters[..] {
            return;
        }
        self.labels.extend(fresh[have..].iter().map(label));
        self.chapters = fresh.to_vec();
    }

    pub fn next(&self) -> Option<usize> {
        let next = self.sec().index + 1;
        (next < self.chapters.len()).then_some(next)
    }

    pub fn previous(&self) -> Option<usize> {
        self.sec().index.checked_sub(1)
    }

    fn mode(&self) -> Mode {
        self.settings.mode
    }

    /// The block at the top of what's shown.
    fn block(&self) -> usize {
        let last = self.sec().parts().saturating_sub(2);
        self.spot.part.saturating_sub(1).min(last)
    }

    /// The share of the chapter's words read, 0 to 1.
    fn fraction(&self) -> f32 {
        if self.at_end {
            return 1.0;
        }
        let Some(text) = self.sec().text() else {
            return 0.0;
        };
        if self.spot.part == 0 || text.total() == 0 {
            return 0.0;
        }
        let block = self.block();
        let (from, to) = (text.words[block] as f32, text.words[block + 1] as f32);
        let into = match self.mode() {
            Mode::Strip => self.spot.into,
            Mode::Pages => self
                .pages
                .borrow()
                .as_ref()
                .map_or(0.0, |l| l.into(self.spot.part, self.spot.line)),
        };
        ((from + (to - from) * into.clamp(0.0, 1.0)) / text.total() as f32).min(1.0)
    }

    /// "8 min left in chapter".
    fn time_left(&self) -> Option<String> {
        let text = self.sec().text()?;
        if self.at_end {
            return Some("End of the chapter".into());
        }
        let left = (text.total() as f32 * (1.0 - self.fraction())) as usize;
        Some(format!("{} min left in chapter", minutes(left)))
    }

    // The column's parts, each chapter's after the one before, and one at the very end.

    fn count(&self) -> usize {
        self.sections.iter().map(Section::parts).sum::<usize>() + 1
    }

    fn item(&self, section: usize, part: usize) -> usize {
        let before: usize = self.sections[..section].iter().map(Section::parts).sum();
        before + part
    }

    /// The section and part that item `i` of the column is; `None` for the one at the end.
    fn locate(&self, mut i: usize) -> Option<(usize, usize)> {
        for (s, section) in self.sections.iter().enumerate() {
            if i < section.parts() {
                return Some((s, i));
            }
            i -= section.parts();
        }
        None
    }

    /// Changes which parts the column has, and keeps what's at its top where it is.
    fn rearrange(&mut self, change: impl FnOnce(&mut TextReader)) {
        let top = self.list.logical_scroll_top();
        let held = self
            .locate(top.item_ix)
            .map(|(s, part)| (self.sections[s].generation, part, self.sections[s].parts()));
        change(self);
        self.list.reset(self.count());
        self.measured.set(false);
        let there = held.and_then(|(generation, part, parts)| {
            let s = self
                .sections
                .iter()
                .position(|s| s.generation == generation)?;
            let part = part.min(self.sections[s].parts() - 1);
            // Its text only just came in: there was no place in it yet.
            let same = parts == self.sections[s].parts();
            Some(ListOffset {
                item_ix: self.item(s, part),
                offset_in_item: if same { top.offset_in_item } else { px(0.) },
            })
        });
        self.list.scroll_to(there.unwrap_or(ListOffset {
            item_ix: self.item(self.at, self.spot.part.min(self.sec().parts() - 1)),
            offset_in_item: px(0.),
        }));
    }

    /// Shows `spot` of the chapter being read.
    fn go(&mut self, spot: Spot, ctx: &Ctx) -> Option<String> {
        self.spot = spot;
        self.at_end = false;
        if self.mode() == Mode::Strip {
            let part = spot.part.min(self.sec().parts() - 1);
            self.spot = Spot::part(part);
            self.list.scroll_to(ListOffset {
                item_ix: self.item(self.at, part),
                offset_in_item: px(0.),
            });
        }
        self.track(ctx).err().map(|e| format!("{e:#}"))
    }

    /// Goes where the chapter was opened at, now that its text is there.
    fn landed(&mut self, ctx: &Ctx) -> Option<String> {
        let count = self.sec().text()?.blocks().len();
        let repeated = self.sec().text()?.repeated;
        let spot = match self.land.take()? {
            // The start is the title, not the first paragraph.
            Land::Block(b) if b as usize <= repeated => Spot::default(),
            Land::Block(b) => Spot::part((b as usize).min(count - 1) + 1),
            Land::Resume(p) => match resume_paragraph(Some(&p), count) {
                b if b <= repeated => Spot::default(),
                b => Spot::part(b + 1),
            },
            Land::End if self.mode() == Mode::Strip => Spot::part(count),
            Land::End => Spot::part(usize::MAX),
        };
        self.go(spot, ctx)
    }

    /// Opens a chapter in place of everything shown, or goes to it when it's there already.
    fn open_chapter(
        &mut self,
        index: usize,
        land: Land,
        ctx: &Ctx,
        rt: &Handle,
    ) -> (Task<Msg>, Option<String>) {
        if index >= self.chapters.len() {
            return (Task::none(), None);
        }
        self.land = Some(land);
        self.at_end = false;
        self.spot = Spot::default();
        let here = self
            .sections
            .iter()
            .position(|s| s.index == index && s.text().is_some());
        if let Some(s) = here {
            self.at = s;
            let note = self.landed(ctx);
            self.trim();
            self.refind();
            return (self.neighbors(rt), note);
        }
        let (section, task) =
            Section::load(index, self.chapters[index].clone(), self.source.clone(), rt);
        self.sections = vec![section];
        self.at = 0;
        self.above = None;
        self.list.reset(self.count());
        self.measured.set(false);
        (task, None)
    }

    fn loaded(
        &mut self,
        generation: u64,
        result: Result<Arc<Text>, String>,
        ctx: &Ctx,
        rt: &Handle,
    ) -> (Task<Msg>, Option<String>) {
        let source = self.source.clone();
        if self
            .above
            .as_ref()
            .is_some_and(|s| s.generation == generation)
        {
            let mut above = self.above.take().expect("just checked");
            return match result {
                Ok(text) => {
                    above.load = Load::Ready(text);
                    let images = above.fetch_images(&source, rt);
                    self.rearrange(|r| {
                        r.sections.insert(0, above);
                        r.at += 1;
                    });
                    (images, None)
                }
                Err(e) => {
                    let name = &self.labels[above.index];
                    (Task::none(), Some(format!("{name} didn't load: {e}")))
                }
            };
        }
        let found = self
            .sections
            .iter()
            .position(|s| s.generation == generation);
        let Some(s) = found else {
            return (Task::none(), None);
        };
        let mut images = Task::none();
        self.rearrange(|r| {
            r.sections[s].load = match result {
                Ok(text) => Load::Ready(text),
                Err(e) => Load::Failed(e),
            };
            images = r.sections[s].fetch_images(&source, rt);
        });
        let mut note = None;
        if s == self.at {
            note = self.landed(ctx);
            self.refind();
        }
        let waiting = self
            .speaking
            .as_ref()
            .is_some_and(|sp| sp.waiting && sp.generation == generation);
        let speech = match waiting {
            true if self.sections[s].text().is_some() => self.speak(s, 0, rt),
            true => {
                self.speaking = None;
                Task::none()
            }
            false => Task::none(),
        };
        (Task::batch([images, speech, self.neighbors(rt)]), note)
    }

    /// Starts loading the next chapter as the end of this one nears.
    fn neighbors(&mut self, rt: &Handle) -> Task<Msg> {
        if self.at + 1 < self.sections.len() {
            return Task::none();
        }
        let (Some(text), Some(next)) = (self.sec().text(), self.next()) else {
            return Task::none();
        };
        if text.total() as f32 * (1.0 - self.fraction()) > NEXT_AT as f32 {
            return Task::none();
        }
        let (section, task) =
            Section::load(next, self.chapters[next].clone(), self.source.clone(), rt);
        self.rearrange(|r| r.sections.push(section));
        task
    }

    /// Keeps no more than one chapter before the one being read, and one after.
    fn trim(&mut self) {
        // The chapter being read aloud stays, wherever it's scrolled to.
        let spoken = self.speaking.as_ref().map(|s| s.generation);
        let first = self.at.saturating_sub(1);
        let spoken_at =
            |r: &TextReader| r.sections.iter().position(|s| Some(s.generation) == spoken);
        let from = spoken_at(self).map_or(first, |s| s.min(first));
        let to = (self.at + 2).max(spoken_at(self).map_or(0, |s| s + 1));
        if from == 0 && to >= self.sections.len() {
            return;
        }
        self.rearrange(|r| {
            r.sections.truncate(to);
            r.sections.drain(..from);
            r.at -= from;
        });
    }

    /// Looks at where the column is scrolled to: follows the reading into the chapter
    /// before or after, and saves it.
    fn moved(&mut self, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        if self.mode() != Mode::Strip || !self.measured.get() || self.sections.is_empty() {
            return (Task::none(), None);
        }
        let view = self.list.viewport_bounds();
        let top = self.list.logical_scroll_top();
        // The chapter a third of the way down is the one being read.
        let line = view.top() + view.size.height / 3.0;
        let mut i = top.item_ix;
        while i + 1 < self.count()
            && self
                .list
                .bounds_for_item(i)
                .is_some_and(|b| b.bottom() <= line)
        {
            i += 1;
        }
        let last = self.sections.len() - 1;
        let s = self.locate(i).map_or(last, |(s, _)| s);
        let mut note = None;
        let mut said = |r: anyhow::Result<()>| {
            if let Err(e) = r {
                note.get_or_insert(format!("{e:#}"));
            }
        };
        for read in self.at..s {
            said(self.mark_read(read, ctx));
        }
        let turned = s != self.at;
        self.at = s;
        self.spot = match self.locate(top.item_ix) {
            Some((at, part)) if at == s => {
                let height = self
                    .list
                    .bounds_for_item(top.item_ix)
                    .map_or(0.0, |b| f32::from(b.size.height));
                Spot {
                    part,
                    line: 0,
                    into: f32::from(top.offset_in_item) / height.max(1.0),
                }
            }
            Some(_) => Spot::default(),
            None => Spot::part(self.sec().parts() - 1),
        };
        let end = self.item(s, self.sections[s].parts() - 1);
        self.at_end = self.sections[s].text().is_some()
            && (top.item_ix > end
                || self
                    .list
                    .bounds_for_item(end)
                    .is_some_and(|b| b.bottom() <= view.bottom() + px(2.)));
        said(self.track(ctx));
        if self.at_end && self.next().is_none() {
            self.autoscroll = None;
        }
        if turned {
            self.trim();
            self.refind();
        }
        (self.neighbors(rt), note)
    }

    /// Saves the block being read, and marks the chapter read once its end is on screen.
    fn track(&mut self, ctx: &Ctx) -> anyhow::Result<()> {
        let sec = self.sec();
        let Some(text) = sec.text() else {
            return Ok(());
        };
        let (generation, count) = (sec.generation, text.blocks().len());
        if self.spot.part == usize::MAX {
            // Not known until the pages are cut.
            return Ok(());
        }
        let block = self.block();
        if self.saved != Some((generation, block)) {
            self.saved = Some((generation, block));
            let number = self.chapter().number;
            ctx.db.save_page(
                self.series.id,
                number,
                &self.source_id,
                block as u32,
                count as u32,
            )?;
        }
        if self.at_end {
            self.mark_read(self.at, ctx)?;
        }
        Ok(())
    }

    fn mark_read(&mut self, s: usize, ctx: &Ctx) -> anyhow::Result<()> {
        let section = &mut self.sections[s];
        if section.marked_read || section.text().is_none() {
            return Ok(());
        }
        section.marked_read = true;
        let number = self.chapters[section.index].number;
        ctx.db.set_read(self.series.id, number, true)?;
        self.read.insert(number);
        ctx.tracked_read(self.series.id)
    }

    /// Takes in how the pages were cut: where the end is, and what's on the one shown.
    fn laid(&mut self, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        if self.mode() != Mode::Pages {
            return (Task::none(), None);
        }
        let shown = {
            let laid = self.pages.borrow();
            let Some(laid) = laid
                .as_ref()
                .filter(|l| l.generation() == self.sec().generation)
            else {
                return (Task::none(), None);
            };
            let shown = laid.shown(self.spot.part, self.spot.line);
            let first = laid.first_on(shown.start);
            (shown.end >= laid.len(), first)
        };
        self.at_end = shown.0;
        // The last page has a place of its own once it's known.
        if self.spot.part == usize::MAX {
            let (part, line) = shown.1;
            self.spot = Spot {
                part,
                line,
                into: 0.0,
            };
        }
        let note = self.track(ctx).err().map(|e| format!("{e:#}"));
        (self.neighbors(rt), note)
    }

    fn turn(&mut self, by: i32, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        if self.sec().text().is_some() {
            let to = {
                let laid = self.pages.borrow();
                let Some(laid) = laid
                    .as_ref()
                    .filter(|l| l.generation() == self.sec().generation)
                else {
                    return (Task::none(), None);
                };
                let shown = laid.shown(self.spot.part, self.spot.line);
                let to = shown.start as i32 + by * laid.per() as i32;
                (0..laid.len() as i32)
                    .contains(&to)
                    .then(|| laid.first_on(to as usize))
            };
            if let Some((part, line)) = to {
                self.spot = Spot {
                    part,
                    line,
                    into: 0.0,
                };
                return self.laid(ctx, rt);
            }
        }
        if by > 0 {
            let read = self.mark_read(self.at, ctx).err();
            let Some(next) = self.next() else {
                return (
                    Task::none(),
                    Some("That's the last chapter there is.".into()),
                );
            };
            let (task, note) = self.open_chapter(next, Land::Block(0), ctx, rt);
            return (task, note.or(read.map(|e| format!("{e:#}"))));
        }
        match self.previous() {
            Some(previous) => self.open_chapter(previous, Land::End, ctx, rt),
            None => (Task::none(), None),
        }
    }

    /// Scrolls the column by `dy` points; the reader hears where it got to once it's drawn.
    fn scroll(&mut self, dy: f32) {
        if self.measured.get() {
            self.list.scroll_by(px(dy));
        }
    }

    /// Handles a message. Returns the follow-up work and a note to show, if any.
    pub fn update(&mut self, msg: Msg, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        match msg {
            Msg::Loaded(generation, result) => return self.loaded(generation, result, ctx, rt),
            Msg::Image(generation, block, result) => {
                let art = match result {
                    Ok((picture, size)) => Art::Here(picture, size),
                    Err(e) => Art::Failed(e),
                };
                let found = self
                    .sections
                    .iter()
                    .position(|s| s.generation == generation);
                if let Some(s) = found {
                    self.sections[s].images.insert(block, art);
                    self.images += 1;
                    let i = self.item(s, block + 1);
                    self.list.remeasure_items(i..i + 1);
                }
            }
            Msg::Moved => return self.moved(ctx, rt),
            Msg::Laid => return self.laid(ctx, rt),
            Msg::Above => {
                let top = self.list.logical_scroll_top();
                let at_top = top.item_ix == 0 && top.offset_in_item <= px(0.5);
                let previous = self.sections[0].index.checked_sub(1);
                if let Some(previous) = previous
                    && at_top
                    && self.mode() == Mode::Strip
                    && self.above.is_none()
                    && self.sections[0].text().is_some()
                {
                    let (section, task) = Section::load(
                        previous,
                        self.chapters[previous].clone(),
                        self.source.clone(),
                        rt,
                    );
                    self.above = Some(section);
                    return (task, None);
                }
            }
            Msg::Turn(by) => return self.turn(by, ctx, rt),
            Msg::By(dy) => match self.mode() {
                Mode::Strip => self.scroll(dy),
                Mode::Pages => return self.turn(if dy > 0.0 { 1 } else { -1 }, ctx, rt),
            },
            Msg::Screen(forward) => {
                let sign = if forward { 1 } else { -1 };
                match self.mode() {
                    // A line or two stays, to find where you were by.
                    Mode::Strip => {
                        let height = f32::from(self.list.viewport_bounds().size.height);
                        let keep = 2.0 * self.settings.size * self.settings.line_height;
                        self.scroll(sign as f32 * (height - keep).max(height * 0.5));
                    }
                    Mode::Pages => return self.turn(sign, ctx, rt),
                }
            }
            Msg::Seek(to) => {
                let Some(text) = self.sec().text() else {
                    return (Task::none(), None);
                };
                let words = (to.clamp(0.0, 1.0) * text.total() as f32) as usize;
                let block = text.words.partition_point(|&w| w <= words) - 1;
                let block = block.min(text.blocks().len() - 1);
                let part = if words == 0 { 0 } else { block + 1 };
                let part = if to >= 1.0 && self.mode() == Mode::Pages {
                    usize::MAX
                } else {
                    part
                };
                let note = self.go(Spot::part(part), ctx);
                let (task, laid) = self.laid(ctx, rt);
                return (Task::batch([task, self.neighbors(rt)]), note.or(laid));
            }
            Msg::Chapter(index) => return self.open_chapter(index, Land::Block(0), ctx, rt),
            Msg::ChapterFromEnd(index) => return self.open_chapter(index, Land::End, ctx, rt),
            Msg::Open(index, block) => {
                return self.open_chapter(index, Land::Block(block), ctx, rt);
            }
            Msg::Click(x) => match self.mode() {
                Mode::Pages if x < 0.33 => return self.turn(-1, ctx, rt),
                Mode::Pages if x > 0.67 => return self.turn(1, ctx, rt),
                _ => self.bars = !self.bars,
            },
            Msg::Set(settings) => return self.set(settings.clamped(), ctx, rt),
            Msg::ToggleBars => self.bars = !self.bars,
            Msg::ToggleFullscreen => {
                self.fullscreen = !self.fullscreen;
                let mode = if self.fullscreen {
                    window::Mode::Fullscreen
                } else {
                    window::Mode::Windowed
                };
                return (window::set_mode(mode), None);
            }
            Msg::TogglePanel => {
                self.panel = !self.panel;
                if self.panel {
                    return (self.list_voices(rt), None);
                }
            }
            Msg::Side(side) => {
                self.side = side.filter(|s| self.side != Some(*s));
                if self.side == Some(Side::Contents) {
                    return (view::show_in_contents(self.contents_offset()), None);
                }
            }
            Msg::ToggleBookmark => {
                if self.sec().text().is_some() {
                    let mark = self.marked().cloned().unwrap_or_else(|| Bookmark {
                        chapter: self.chapter().number.to_string(),
                        page: self.block() as u32,
                    });
                    toggle_bookmark(&mut self.bookmarks, mark);
                }
            }
            Msg::ToggleAutoScroll => {
                self.autoscroll = match self.autoscroll {
                    None if self.mode() == Mode::Strip => Some(Instant::now()),
                    _ => None,
                };
            }
            Msg::Frame(now) => {
                if let Some(last) = self.autoscroll {
                    self.autoscroll = Some(now);
                    let passed = now.duration_since(last).as_secs_f32().min(0.1);
                    self.scroll(passed * self.settings.scroll_speed);
                }
            }
            Msg::Retry => {
                let land = self.land.take().unwrap_or(Land::Block(0));
                return self.open_chapter(self.sec().index, land, ctx, rt);
            }
            Msg::OpenFind => {
                if self.search.is_none() {
                    self.search = Some(Search {
                        query: String::new(),
                        hits: Vec::new(),
                        at: 0,
                        generation: self.sec().generation,
                    });
                }
                self.bars = true;
                return (widget::focus(FIND_INPUT), None);
            }
            Msg::Find(query) => {
                let generation = self.sec().generation;
                let hits = self
                    .sec()
                    .text()
                    .map(|t| t.text.find(&query))
                    .unwrap_or_default();
                let block = self.block();
                let at = hits.iter().position(|h| h.block >= block).unwrap_or(0);
                self.search = Some(Search {
                    query,
                    hits,
                    at,
                    generation,
                });
                return self.show_hit(ctx, rt);
            }
            Msg::StepFind(by) => {
                if let Some(search) = &mut self.search
                    && !search.hits.is_empty()
                {
                    let count = search.hits.len() as i32;
                    search.at = (search.at as i32 + by).rem_euclid(count) as usize;
                    return self.show_hit(ctx, rt);
                }
            }
            Msg::CloseFind => self.search = None,
            Msg::ToggleSpeech => return (self.toggle_speech(rt), None),
            Msg::StopSpeech => self.speaking = None,
            Msg::SkipSpeech(by) => return (self.skip_speech(by, rt), None),
            Msg::Speech(run, event) => return self.spoke(run, event, ctx, rt),
            Msg::Voices(voices) => self.voices = Some(voices),
            Msg::Drag => return (window::drag(), None),
            // The app closes the reader.
            Msg::Close => {}
        }
        (Task::none(), None)
    }

    fn set(&mut self, new: TextSettings, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        let old = std::mem::replace(&mut self.settings, new);
        let new = &self.settings;
        let voice = old.voice != new.voice || old.speech_rate != new.speech_rate;
        let mut note = None;
        if old.mode != new.mode {
            self.autoscroll = None;
            let spot = Spot::part(self.spot.part);
            if self.mode() == Mode::Strip {
                self.rearrange(|_| {});
            }
            note = self.go(spot, ctx);
        } else {
            self.list.remeasure();
        }
        // Goes on from the paragraph it's in, in the new voice.
        let speech = match &self.speaking {
            Some(s) if voice && !s.paused && !s.waiting => {
                let (generation, part) = (s.generation, s.part);
                match self
                    .sections
                    .iter()
                    .position(|s| s.generation == generation)
                {
                    Some(s) => self.speak(s, part, rt),
                    None => Task::none(),
                }
            }
            _ => Task::none(),
        };
        (speech, note)
    }

    /// The bookmark on what's shown, if there's one.
    fn marked(&self) -> Option<&Bookmark> {
        let chapter = self.chapter().number.to_string();
        let from = self.block();
        let to = match self.mode() {
            Mode::Strip => from,
            Mode::Pages => {
                let laid = self.pages.borrow();
                laid.as_ref()
                    .filter(|l| l.generation() == self.sec().generation)
                    .and_then(|l| l.last_on_screen(self.spot.part, self.spot.line))
                    .map_or(from, |part| part.saturating_sub(1).max(from))
            }
        };
        self.bookmarks
            .iter()
            .find(|b| b.chapter == chapter && (from..=to).contains(&(b.page as usize)))
    }

    /// Shows byte `at` of `block` in section `s`, with what's before it above it, unless
    /// it's on screen already.
    fn reveal(&mut self, s: usize, part: usize, at: usize, ctx: &Ctx) -> Option<String> {
        match self.mode() {
            Mode::Strip => {
                if self.on_screen(s, part) {
                    return None;
                }
                self.at = s;
                // From the one before, when that leaves room for this one.
                let short = part >= 2
                    && self.sec().text().is_some_and(|t| {
                        let block = part - 2;
                        t.words[block + 1] - t.words[block] < 80
                            && !matches!(t.blocks()[block], Block::Image { .. })
                    });
                self.go(Spot::part(if short { part - 1 } else { part }), ctx)
            }
            Mode::Pages => {
                self.at = s;
                let line = {
                    let laid = self.pages.borrow();
                    laid.as_ref()
                        .filter(|l| l.generation() == self.sec().generation)
                        .map_or(0, |l| l.line_of(part, at))
                };
                self.spot = Spot {
                    part,
                    line,
                    into: 0.0,
                };
                self.track(ctx).err().map(|e| format!("{e:#}"))
            }
        }
    }

    /// Whether a part is on screen, all of it, or as much as fits.
    fn on_screen(&self, s: usize, part: usize) -> bool {
        match self.mode() {
            Mode::Strip => {
                let view = self.list.viewport_bounds();
                self.measured.get()
                    && self
                        .list
                        .bounds_for_item(self.item(s, part))
                        .is_some_and(|b| b.top() >= view.top() && b.bottom() <= view.bottom())
            }
            Mode::Pages => {
                s == self.at
                    && self
                        .pages
                        .borrow()
                        .as_ref()
                        .is_some_and(|l| l.shows(self.spot.part, self.spot.line, part))
            }
        }
    }

    /// Looks for the same words again, in the chapter now being read.
    fn refind(&mut self) {
        let sec = self.sec();
        let (generation, text) = (sec.generation, sec.text().cloned());
        if let Some(search) = &mut self.search
            && search.generation != generation
        {
            search.generation = generation;
            search.at = 0;
            search.hits = text.map(|t| t.text.find(&search.query)).unwrap_or_default();
        }
    }

    fn show_hit(&mut self, ctx: &Ctx, rt: &Handle) -> (Task<Msg>, Option<String>) {
        let hit = self.search.as_ref().and_then(|s| s.hits.get(s.at)).cloned();
        let Some(hit) = hit else {
            return (Task::none(), None);
        };
        let note = self.reveal(self.at, hit.block + 1, hit.range.start, ctx);
        let (task, laid) = self.laid(ctx, rt);
        (task, note.or(laid))
    }

    // Reading aloud.

    /// Reads section `s` aloud from `part` on.
    fn speak(&mut self, s: usize, part: usize, rt: &Handle) -> Task<Msg> {
        let section = &self.sections[s];
        let Some(text) = section.text() else {
            return Task::none();
        };
        let title = view::title(&self.chapters[section.index]);
        let title = [title.over, Some(title.name)].into_iter().flatten();
        let title = title.collect::<Vec<_>>().join(". ");
        let parts = std::iter::once((0, title))
            .chain(
                text.blocks()
                    .iter()
                    .enumerate()
                    .skip(text.repeated)
                    .map(|(i, b)| (i + 1, b.text())),
            )
            .filter(|(i, t)| *i >= part && speech::speakable(t))
            .collect();
        let run = NEXT.fetch_add(1, Ordering::Relaxed);
        let voice = Voice {
            name: self.settings.voice.clone(),
            rate: self.settings.speech_rate,
        };
        #[cfg(not(test))]
        let events = speech::speak(parts, voice);
        #[cfg(test)]
        let events = speech::pretend(parts, voice);
        let (task, handle) = Task::run(events, move |e| Msg::Speech(run, e)).abortable();
        self.autoscroll = None;
        self.speaking = Some(Speaking {
            run,
            generation: section.generation,
            part,
            paused: false,
            waiting: false,
            _task: Some(handle.abort_on_drop()),
        });
        Task::batch([task, self.list_voices(rt)])
    }

    /// As if the part at the top were being read aloud, for a picture of it.
    #[cfg(test)]
    pub fn pose_speaking(&mut self) {
        self.speaking = Some(Speaking {
            run: 0,
            generation: self.sec().generation,
            part: self.block() + 2,
            paused: false,
            waiting: false,
            _task: None,
        });
    }

    fn toggle_speech(&mut self, rt: &Handle) -> Task<Msg> {
        let Some(speaking) = &mut self.speaking else {
            // From the first part that's all there, so not from halfway one.
            let mut part = self.spot.part.min(self.sec().parts() - 1);
            let cut = match self.mode() {
                Mode::Strip => self.spot.into > 0.05,
                Mode::Pages => self.spot.line > 0,
            };
            if cut && part + 1 < self.sec().parts() {
                part += 1;
            }
            return self.speak(self.at, part, rt);
        };
        if !speaking.paused {
            speaking.paused = true;
            speaking._task = None;
            return Task::none();
        }
        let (generation, part) = (speaking.generation, speaking.part);
        let s = self
            .sections
            .iter()
            .position(|s| s.generation == generation)
            .filter(|&s| self.sections[s].text().is_some());
        match s {
            Some(s) => self.speak(s, part, rt),
            None => {
                self.speaking = None;
                Task::none()
            }
        }
    }

    fn skip_speech(&mut self, by: i32, rt: &Handle) -> Task<Msg> {
        let Some(speaking) = &self.speaking else {
            return Task::none();
        };
        let (generation, paused, mut part) = (speaking.generation, speaking.paused, speaking.part);
        let s = self
            .sections
            .iter()
            .position(|s| s.generation == generation);
        let Some((s, text)) = s.and_then(|s| Some((s, self.sections[s].text()?.clone()))) else {
            return Task::none();
        };
        let step = by.signum();
        loop {
            let to = part as i32 + step;
            if to < 0 || to as usize > text.blocks().len() {
                return Task::none();
            }
            part = to as usize;
            if part == 0
                || (part > text.repeated && speech::speakable(&text.blocks()[part - 1].text()))
            {
                break;
            }
        }
        if paused {
            if let Some(speaking) = &mut self.speaking {
                speaking.part = part;
            }
            return Task::none();
        }
        self.speak(s, part, rt)
    }

    fn spoke(
        &mut self,
        run: u64,
        event: Event,
        ctx: &Ctx,
        rt: &Handle,
    ) -> (Task<Msg>, Option<String>) {
        let Some(speaking) = self.speaking.as_ref().filter(|s| s.run == run) else {
            return (Task::none(), None);
        };
        let (generation, before) = (speaking.generation, speaking.part);
        let s = self
            .sections
            .iter()
            .position(|s| s.generation == generation);
        let Some(s) = s else {
            self.speaking = None;
            return (Task::none(), None);
        };
        match event {
            Event::Started(part) => {
                // Goes along, unless you've gone to look at something else.
                let follows = part == before || self.on_screen(s, before);
                if let Some(speaking) = &mut self.speaking {
                    speaking.part = part;
                }
                if !follows || self.on_screen(s, part) {
                    return (Task::none(), None);
                }
                let note = self.reveal(s, part, 0, ctx);
                let (task, laid) = self.laid(ctx, rt);
                (task, note.or(laid))
            }
            Event::Failed(e) => {
                self.speaking = None;
                (Task::none(), Some(e))
            }
            Event::Finished => {
                let read = self.mark_read(s, ctx).err().map(|e| format!("{e:#}"));
                let index = self.sections[s].index + 1;
                if index >= self.chapters.len() {
                    self.speaking = None;
                    return (Task::none(), read);
                }
                let mut tasks = Vec::new();
                if s + 1 == self.sections.len() {
                    let (section, task) =
                        Section::load(index, self.chapters[index].clone(), self.source.clone(), rt);
                    self.rearrange(|r| r.sections.push(section));
                    tasks.push(task);
                }
                let follows = s == self.at;
                let next = self.sections[s + 1].generation;
                if self.sections[s + 1].text().is_some() {
                    tasks.push(self.speak(s + 1, 0, rt));
                } else if let Some(speaking) = &mut self.speaking {
                    speaking.generation = next;
                    speaking.part = 0;
                    speaking.waiting = true;
                }
                let mut note = read;
                if follows {
                    self.at = s + 1;
                    note = self.go(Spot::default(), ctx).or(note);
                    self.trim();
                    self.refind();
                }
                (Task::batch(tasks), note)
            }
        }
    }

    /// Asks which voices there are, the first time they're wanted.
    fn list_voices(&mut self, rt: &Handle) -> Task<Msg> {
        if self.voices.is_some() {
            return Task::none();
        }
        self.voices = Some(Vec::new());
        let job = rt.spawn(speech::voices());
        Task::perform(job, |v| Msg::Voices(v.unwrap_or_default()))
    }

    /// Esc inside the reader: closes the search, then the panels. `None` when there's
    /// nothing of its own to leave.
    pub fn escape(&mut self) -> Option<Task<Msg>> {
        if self.search.is_some() {
            self.search = None;
        } else if self.panel {
            self.panel = false;
        } else if self.side.is_some() {
            self.side = None;
        } else {
            return None;
        }
        Some(Task::none())
    }

    /// What a key does here.
    pub fn key(&self, key: &Key, modifiers: Modifiers) -> Option<Msg> {
        let s = &self.settings;
        let pages = self.mode() == Mode::Pages;
        let set = |change: fn(&mut TextSettings)| {
            let mut new = s.clone();
            change(&mut new);
            Some(Msg::Set(Box::new(new)))
        };
        if modifiers.command() {
            return match key.as_ref() {
                Key::Character("f") => Some(Msg::OpenFind),
                Key::Character("+" | "=") => set(|s| s.size += 1.0),
                Key::Character("-") => set(|s| s.size -= 1.0),
                Key::Character("0") => set(|s| s.size = TextSettings::default().size),
                _ => None,
            };
        }
        match key.as_ref() {
            Key::Named(Named::Space) => Some(Msg::Screen(!modifiers.shift())),
            Key::Named(Named::PageDown) => Some(Msg::Screen(true)),
            Key::Named(Named::PageUp) => Some(Msg::Screen(false)),
            Key::Named(Named::ArrowDown) | Key::Character("j") => Some(Msg::By(90.0)),
            Key::Named(Named::ArrowUp) | Key::Character("k") => Some(Msg::By(-90.0)),
            Key::Named(Named::ArrowRight) if pages => Some(Msg::Turn(1)),
            Key::Named(Named::ArrowLeft) if pages => Some(Msg::Turn(-1)),
            Key::Named(Named::ArrowRight) | Key::Character("n" | "l") => {
                self.next().map(Msg::Chapter)
            }
            Key::Named(Named::ArrowLeft) | Key::Character("p" | "h") => {
                self.previous().map(Msg::Chapter)
            }
            Key::Named(Named::Home) => Some(Msg::Seek(0.0)),
            Key::Named(Named::End) => Some(Msg::Seek(1.0)),
            Key::Named(Named::Tab) => Some(Msg::ToggleBars),
            Key::Named(Named::F11) | Key::Character("f") => Some(Msg::ToggleFullscreen),
            Key::Named(Named::Enter) if self.search.is_some() => {
                Some(Msg::StepFind(if modifiers.shift() { -1 } else { 1 }))
            }
            Key::Character("/") => Some(Msg::OpenFind),
            Key::Character("+" | "=") => set(|s| s.size += 1.0),
            Key::Character("-") => set(|s| s.size -= 1.0),
            Key::Character("m") => set(|s| {
                s.mode = match s.mode {
                    Mode::Strip => Mode::Pages,
                    Mode::Pages => Mode::Strip,
                }
            }),
            Key::Character("d") => set(|s| s.two_pages = !s.two_pages),
            Key::Character("]") => set(|s| s.scroll_speed *= 1.25),
            Key::Character("[") => set(|s| s.scroll_speed /= 1.25),
            Key::Character("b") => Some(Msg::ToggleBookmark),
            Key::Character("a") => Some(Msg::ToggleAutoScroll),
            Key::Character("r") => Some(Msg::ToggleSpeech),
            Key::Character("t") => Some(Msg::Side(Some(Side::Contents))),
            Key::Character("o") => Some(Msg::TogglePanel),
            _ => None,
        }
    }

    /// The room for the text: the window less the bars and panels shown.
    fn body(&self) -> (f32, f32) {
        let mut w = self.window.0;
        let mut h = self.window.1 - LINE_H;
        if self.side.is_some() {
            w -= view::SIDE_W;
        }
        if self.panel {
            w -= view::PANEL_W;
        }
        if self.bars {
            h -= BAR_H + BOTTOM_H;
        }
        (w.max(240.0), h.max(200.0))
    }
}

/// A chapter in the contents and the picker: "Vol 3 · Prologue", "7. A Mad Tea-Party".
pub fn label(c: &ChapterRef) -> SharedString {
    let name = chapter_name(c.number, c.title.as_deref(), c.source.slug());
    match c.number.volume() {
        Some(volume) => format!("Vol {volume} · {name}").into(),
        None => name.into(),
    }
}
