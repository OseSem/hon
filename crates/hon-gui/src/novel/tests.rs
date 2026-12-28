//! The reader in the app, reading EPUBs written for the test. Nothing is drawn to look at,
//! but it's laid out, so scrolling and pages are real.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use hon::commands::Ctx;
use hon::config::{Config, Paths};
use hon_core::db::Db;
use hon_core::local::LocalSource;
use hon_core::model::{ChapterNo, ChapterRef, MangaRef, PageRef, SourceId};
use hon_core::novels::LocalNovels;
use hon_core::sources::Source;
use hon_core::text::{Align, Block, ChapterText, Span};

use super::{Msg, Side, TextReader};
use crate::covers::Covers;
use crate::settings::{self, Mode, TextSettings};
use crate::snapshots::Harness;
use crate::{Launch, Message, Pref, Screen, Started, sources, views};

/// Chapters of 30 paragraphs; paragraph `n` says "paragraph n" and one in ten "lantern".
struct Site;

fn no(s: &str) -> ChapterNo {
    ChapterNo::parse_key(s).unwrap()
}

#[async_trait::async_trait]
impl Source for Site {
    fn id(&self) -> SourceId {
        SourceId::new("site", "Site")
    }

    async fn search(&self, _: &str) -> anyhow::Result<Vec<MangaRef>> {
        unreachable!()
    }

    async fn chapters(&self, _: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
        unreachable!()
    }

    async fn pages(&self, _: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
        unreachable!()
    }

    async fn text(&self, _: &ChapterRef) -> anyhow::Result<ChapterText> {
        let paragraph = |i: usize| {
            let light = if i % 10 == 5 { " by lantern light" } else { "" };
            let more = " and then some more happens".repeat(i % 7);
            Block::Paragraph {
                spans: vec![Span {
                    text: format!("This is paragraph {i}{light}{more}."),
                    bold: false,
                    italic: false,
                }],
                align: Align::Start,
                quote: false,
            }
        };
        Ok(ChapterText {
            blocks: (0..30).map(paragraph).collect(),
        })
    }

    async fn fetch_page(&self, _: &PageRef) -> anyhow::Result<Vec<u8>> {
        unreachable!()
    }
}

struct Library {
    h: Harness,
    dir: tempfile::TempDir,
}

/// The app with two volumes of three chapters in its library folder.
fn library() -> Library {
    let dir = tempfile::tempdir().unwrap();
    let books = dir.path().join("library");
    let rt = tokio::runtime::Runtime::new().unwrap();
    for volume in 1..=2 {
        let chapters: Vec<(Arc<dyn Source>, ChapterRef)> = (1..=3)
            .map(|n| {
                let chapter = ChapterRef {
                    source: Site.id(),
                    id: String::new(),
                    number: no(&format!("{volume}:{n}")),
                    title: Some(format!("Part {volume}-{n}")),
                    published: None,
                };
                (Arc::new(Site) as Arc<dyn Source>, chapter)
            })
            .collect();
        let dest = book(&books, volume);
        let export = hon_core::download::export("The Tale", &chapters, None, &dest, |_, _| {});
        rt.block_on(export).unwrap();
    }
    std::fs::write(
        dir.path().join("config.toml"),
        format!("library = [{:?}]\n", books.to_string_lossy()),
    )
    .unwrap();
    std::fs::write(dir.path().join("gui.json"), r#"{"covers": false}"#).unwrap();

    let paths = Paths::under(dir.path());
    let config = Config::load(&paths).unwrap();
    let ctx = Rc::new(Ctx {
        sources: Vec::new(),
        db: Db::open(&paths.db_file).unwrap(),
        config: config.clone(),
        tracking: None,
    });
    let data = dir.path().to_path_buf();
    let novels = Arc::new(LocalNovels::new(config.local_roots()));
    let started = Started {
        in_use: crate::InUse::mark_or_warn(&paths),
        latest: Rc::new(RefCell::new(ctx.clone())),
        ctx,
        sources: vec![novels.clone()],
        sources_page: sources::Page::new(paths.db_file.clone(), paths.plugins_dir.clone()),
        covers: Covers::new(data.join("covers")),
        settings: settings::Store::new(&data),
        local: Arc::new(LocalSource::new(config.local_roots())),
        novels,
        paths,
        config,
    };
    Library {
        h: Harness::from(started, rt),
        dir,
    }
}

fn book(books: &Path, volume: u32) -> PathBuf {
    books.join(format!("The Tale {volume}.epub"))
}

impl Library {
    /// Opens a volume as a file manager would.
    fn open(&mut self, volume: u32) {
        self.open_in("library", volume);
    }

    fn open_in(&mut self, folder: &str, volume: u32) {
        let file = book(&self.dir.path().join(folder), volume);
        let args = [file.to_string_lossy().into_owned()];
        self.h
            .send(Message::Launched(Launch::parse(args.into_iter())));
        self.h.draw();
    }

    fn reader(&self) -> &TextReader {
        self.h.app.text_reader().expect("reading a novel")
    }

    fn send(&mut self, msg: Msg) {
        let id = self.h.app.tab().unwrap().id;
        self.h.send(Message::Text(id, msg));
        self.h.draw();
    }

    fn set(&mut self, change: impl FnOnce(&mut TextSettings)) {
        let mut new = self.reader().settings().clone();
        change(&mut new);
        self.send(Msg::Set(Box::new(new)));
    }

    fn chapter(&self) -> String {
        self.reader().chapter().number.to_string()
    }

    /// The chapters marked read, and the paragraph each was left at.
    fn progress(&self) -> HashMap<String, (bool, Option<u32>)> {
        let id = self.h.app.tab().unwrap().series.series.id;
        let db = Db::open(&self.dir.path().join("hon.db")).unwrap();
        let progress = db.progress(id).unwrap();
        let line =
            |(n, p): (ChapterNo, hon_core::db::Progress)| (n.to_string(), (p.read, p.last_page));
        progress.into_iter().map(line).collect()
    }
}

#[test]
fn scrolling_reads_on_into_the_next_chapter_and_resumes() {
    let mut l = library();
    l.open(1);
    assert_eq!(l.chapter(), "1:1");
    assert_eq!(l.reader().fraction(), 0.0);
    // The next one comes in below by itself, since little of this one is left.
    assert_eq!(l.reader().sections.len(), 2);
    let mut screens = 0;
    while l.chapter() == "1:1" {
        l.send(Msg::Screen(true));
        screens += 1;
        assert!(screens < 50, "stuck in the first chapter");
    }
    assert!(screens > 1, "the chapter is more than a screen");
    assert_eq!(l.chapter(), "1:2");
    assert!(l.progress()["1:1"].0, "read to its end");
    assert!(!l.progress()["1:2"].0);

    l.send(Msg::Seek(0.5));
    let left_at = l.reader().block();
    assert!((10..20).contains(&left_at), "halfway is {left_at}");
    assert_eq!(l.progress()["1:2"], (false, Some(left_at as u32)));
    l.send(Msg::Close);
    assert!(l.h.app.text_reader().is_none());
    l.h.send(Message::Continue);
    l.h.draw();
    assert_eq!(l.chapter(), "1:2");
    assert_eq!(l.reader().block(), left_at);

    // Opening its file goes on there too; another volume's starts it.
    l.send(Msg::Close);
    l.open(1);
    assert_eq!((l.chapter().as_str(), l.reader().block()), ("1:2", left_at));
    l.send(Msg::Close);
    l.open(2);
    assert_eq!((l.chapter().as_str(), l.reader().block()), ("2:1", 0));
}

/// An EPUB doesn't have to be in a library folder: many are read from Downloads.
#[test]
fn a_book_outside_the_library_folders_opens_again() {
    let mut l = library();
    let folder = |name: &str| l.dir.path().join(name);
    let (first, second) = (folder("elsewhere"), folder("moved"));
    std::fs::rename(folder("library"), &first).unwrap();
    l.open_in("elsewhere", 1);
    while l.chapter() == "1:1" {
        l.send(Msg::Screen(true));
    }
    let id = l.h.app.tab().unwrap().series.series.id;
    let from_library = |l: &mut Library| {
        l.send(Msg::Close);
        l.h.send(Message::Nav(Screen::Home));
        l.h.send(Message::OpenEntry { id, read: false });
        l.h.app.series().unwrap().chapters().len()
    };
    assert_eq!(from_library(&mut l), 6);
    l.h.send(Message::Continue);
    l.h.draw();
    assert_eq!(l.chapter(), "1:2");

    // Its page has no chapters while the file is gone, and gets them with the file.
    std::fs::rename(&first, &second).unwrap();
    assert_eq!(from_library(&mut l), 0);
    l.h.send(Message::Read(1, 0));
    assert!(l.h.app.text_reader().is_none(), "there's nothing to read");
    l.open_in("moved", 1);
    assert_eq!(l.chapter(), "1:2");
    let page = l.h.app.series().unwrap();
    assert_eq!((page.chapters().len(), page.failed.as_deref()), (6, None));
}

#[test]
fn scrolling_up_at_the_top_brings_the_chapter_before() {
    let mut l = library();
    l.open(2);
    assert_eq!(l.chapter(), "2:1");
    l.send(Msg::Above);
    assert_eq!(l.reader().sections[0].index, 2, "the end of volume 1");
    assert_eq!(l.chapter(), "2:1", "what was on screen stays");
    assert_eq!(l.reader().spot.part, 0);
    l.send(Msg::By(-400.0));
    assert_eq!(l.chapter(), "1:3");
    assert!(l.reader().fraction() > 0.5, "near its end");
}

#[test]
fn pages_turn_through_a_chapter_and_back() {
    let mut l = library();
    l.open(1);
    l.set(|s| s.mode = Mode::Pages);
    let shown = |l: &Library| {
        let r = l.reader();
        let pages = r.pages.borrow();
        let laid = pages.as_ref().unwrap();
        (laid.shown(r.spot.part, r.spot.line), laid.len())
    };
    let (first, count) = shown(&l);
    assert_eq!(first.start, 0);
    assert!(count > first.end, "more pages than are shown");
    let mut at = first;
    loop {
        l.send(Msg::Turn(1));
        if l.chapter() != "1:1" {
            break;
        }
        let (now, _) = shown(&l);
        assert_eq!(now.start, at.end, "no page is skipped");
        at = now;
    }
    assert_eq!(at.end, count, "every page was shown");
    assert_eq!((l.chapter().as_str(), shown(&l).0.start), ("1:2", 0));
    assert!(l.progress()["1:1"].0);
    l.send(Msg::Turn(-1));
    assert_eq!(l.chapter(), "1:1");
    assert_eq!(shown(&l).0, at, "back at its last page");

    // The place holds when the text gets bigger and the pages are cut anew.
    l.send(Msg::Seek(0.5));
    let block = l.reader().block();
    l.set(|s| s.size = 26.0);
    assert!(shown(&l).1 > count);
    let r = l.reader();
    let pages = r.pages.borrow();
    let on = pages.as_ref().unwrap();
    assert!(on.shows(r.spot.part, r.spot.line, block + 1));
}

#[test]
fn finding_words_goes_from_one_to_the_next() {
    let mut l = library();
    l.open(1);
    l.send(Msg::OpenFind);
    l.send(Msg::Find("lantern".into()));
    let at = |l: &Library| {
        let s = l.reader().search.as_ref().unwrap();
        (s.at, s.hits.len(), s.hits.get(s.at).map(|h| h.block))
    };
    // The chapter's title is the first block of its file.
    assert_eq!(at(&l), (0, 3, Some(6)));
    l.send(Msg::StepFind(1));
    assert_eq!(at(&l), (1, 3, Some(16)));
    l.send(Msg::StepFind(-1));
    l.send(Msg::StepFind(-1));
    assert_eq!(at(&l), (2, 3, Some(26)), "round to the last");
    let there = l.reader();
    assert!(there.on_screen(there.at, 27), "it's on screen");
    l.send(Msg::Find("nowhere".into()));
    assert_eq!(at(&l), (0, 0, None));
    l.h.send(Message::Back);
    assert!(l.reader().search.is_none(), "Esc closes the search first");
}

#[test]
fn bookmarks_and_looks_are_kept() {
    let mut l = library();
    l.open(1);
    l.send(Msg::Seek(0.6));
    let block = l.reader().block() as u32;
    l.send(Msg::ToggleBookmark);
    l.set(|s| s.size = 21.0);
    let id = l.h.app.tab().unwrap().series.series.id;
    let marks = l.h.app.bookmarks(id).to_vec();
    assert_eq!((marks[0].chapter.as_str(), marks[0].page), ("1:1", block));
    assert_eq!(l.h.app.prefs().text.size, 21.0);
    let saved = std::fs::read_to_string(l.dir.path().join("gui.json")).unwrap();
    assert!(saved.contains("21"), "{saved}");
    l.send(Msg::Side(Some(Side::Bookmarks)));
    l.send(Msg::Seek(0.0));
    l.send(Msg::Open(0, block));
    assert_eq!(l.reader().block() as u32, block);
    l.send(Msg::ToggleBookmark);
    assert!(l.h.app.bookmarks(id).is_empty());
}

#[test]
fn every_novel_open_looks_the_same() {
    let mut l = library();
    l.open(1);
    l.set(|s| s.size = 21.0);
    let first = l.h.app.tab().unwrap().id;
    l.h.send(Message::Pref(Pref::NovelMode(Mode::Pages)));
    assert_eq!(l.reader().settings().mode, Mode::Pages);
    l.send(Msg::Close);
    l.open(2);
    assert_eq!(l.reader().settings().size, 21.0);
    assert_eq!(l.reader().settings().mode, Mode::Pages);
    assert_eq!(l.h.app.tab().unwrap().id, first, "the series' own tab");
}

#[test]
fn the_font_question_is_answered_once() {
    let mut l = library();
    l.open(1);
    assert!(!l.h.app.prefs().asked_font);
    l.h.app.getting_font = true;
    l.h.send(Message::GotFont(Err("no network".into())));
    assert!(!l.h.app.getting_font, "it can be tried again");
    assert!(!l.h.app.prefs().asked_font);
    let note = l.h.app.notes.last().unwrap();
    assert_eq!(note, "Literata didn't download: no network");
    l.h.send(Message::SystemFont);
    let saved = std::fs::read_to_string(l.dir.path().join("gui.json")).unwrap();
    assert!(saved.contains(r#""asked_font": true"#), "{saved}");
    l.h.send(Message::FontAdded);
    assert_eq!(l.reader().settings().font, "Literata");
}

#[test]
fn reading_aloud_goes_on_to_the_last_chapter() {
    let mut l = library();
    l.open(2);
    l.send(Msg::ToggleSpeech);
    assert!(l.reader().speaking.is_none(), "it's done");
    assert_eq!(l.chapter(), "2:3");
    let progress = l.progress();
    for n in ["2:1", "2:2", "2:3"] {
        assert!(progress[n].0, "{n} was read");
    }
    assert!(!progress.contains_key("1:1"));
}

#[test]
fn a_novel_is_exported_as_one_book() {
    let mut l = library();
    l.open(1);
    l.send(Msg::Close);
    let id = l.h.app.tab().unwrap().series.series.id;
    let facts = l.h.app.facts(id).unwrap();
    assert_eq!(facts.words.len(), 6, "every chapter was counted");
    let dest = l.dir.path().join("all.epub");
    let export = Message::ExportTo(id, views::Batch::All, Some(dest.clone()));
    l.h.send(export);
    assert!(l.h.app.exporting.is_none(), "it's done");
    let book = hon_core::epub::Book::open(&dest).unwrap();
    let titles: Vec<_> = book.chapters.iter().flat_map(|c| c.title.clone()).collect();
    assert_eq!(titles.len(), 6);
    assert_eq!(
        (titles[0].as_str(), titles[5].as_str()),
        ("Part 1-1", "Part 2-3")
    );
}

#[test]
fn volumes_show_the_one_being_read() {
    let mut l = library();
    l.open(1);
    l.send(Msg::Close);
    let shown = |l: &Library, v: &str| l.h.app.series().unwrap().unfolded(v);
    assert!(shown(&l, "Volume 1"));
    assert!(!shown(&l, "Volume 2"));
    l.h.send(Message::FoldVolume("Volume 2".into()));
    l.h.send(Message::FoldVolume("Volume 1".into()));
    assert!(!shown(&l, "Volume 1"));
    assert!(shown(&l, "Volume 2"));
}
