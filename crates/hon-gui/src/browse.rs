//! Going through the sources' own lists on Discover: which source and list are picked, what
//! has been read of each, and the covers the sources give.
//!
//! Only the picked list is read, a page at a time as it's scrolled, and only the covers near
//! the screen are fetched, [`COVERS_AT_ONCE`] at a time per source. So a slow source holds
//! up nothing but its own tab.

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use hon_core::browse::{self, Listing};
use hon_core::model::{BrowseEntry, BrowsePage, MangaRef, Named};
use hon_core::sources::Source;
use tokio::runtime::Handle;

use crate::covers;
use crate::reader::kept::{self, ChapterDir};
use crate::task::Task;
use crate::ui::{Picture, list};

const COVERS_AT_ONCE: usize = 4;
/// How many entries a list's covers are fetched for before it's first drawn.
const FIRST_SEEN: usize = 24;

/// A list: its source's slug and its id there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct At {
    pub source: String,
    pub list: String,
}

impl At {
    /// The id its rows scroll under. Not a `page:` one, so a list keeps its place while a
    /// series from it is open.
    pub fn rows_id(&self) -> String {
        format!("browse:{}:{}", self.source, self.list)
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Shows the source with this slug, or what's trending.
    Tab(Option<String>),
    /// Shows this list of the source shown.
    List(String),
    /// The entries on screen or about to be.
    Shown(At, Range<usize>),
    /// Reads the next page of the list shown, also after it failed.
    More,
    /// Reads the list shown again from its start.
    Reload,
    /// What reading a page came to, and the number it was asked under.
    Page(At, u64, Result<Arc<BrowsePage>, String>),
    /// The cover a source has at a URL; `None` when it couldn't be had.
    Cover(String, String, Option<Picture>),
    /// Opens a series on the source it's listed by.
    Open(Box<BrowseEntry>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Idle,
    /// Reading a page, asked for under this number.
    Loading(u64),
    Failed(String),
}

/// What has been read of a list.
#[derive(Debug)]
pub struct Shelf {
    pub listing: Listing,
    pub state: State,
    /// The last page had nothing new, so the next is only read when asked for.
    stalled: bool,
    seen: Range<usize>,
}

impl Shelf {
    fn new() -> Shelf {
        Shelf {
            listing: Listing::default(),
            state: State::Idle,
            stalled: false,
            seen: 0..FIRST_SEEN,
        }
    }

    pub fn entries(&self) -> &[BrowseEntry] {
        &self.listing.entries
    }

    fn wants_more(&self) -> bool {
        self.state == State::Idle
            && !self.stalled
            && !self.listing.done()
            && self.seen.end >= self.entries().len()
    }
}

enum Art {
    Asked,
    Here(Picture),
    /// The source has none to give: AniList's shows instead.
    Missing,
}

/// The entries that show AniList's cover, for the app to ask for.
type Titles = Vec<MangaRef>;

#[derive(Default)]
pub struct Browse {
    /// The slug of the source shown; `None` shows what's trending.
    source: Option<String>,
    /// The list last picked of each source.
    picked: HashMap<String, String>,
    shelves: HashMap<At, Shelf>,
    /// Covers by source slug, then URL.
    covers: HashMap<String, HashMap<String, Art>>,
    /// Where the covers wait on disk while hon runs.
    dir: Option<Arc<ChapterDir>>,
    /// Counts pages and covers asked for, to tell late answers apart and name files.
    asked: u64,
}

/// The sources that have lists, in the order they're installed.
pub fn browsable(sources: &[Arc<dyn Source>]) -> impl Iterator<Item = &Arc<dyn Source>> {
    sources.iter().filter(|s| !s.lists().is_empty())
}

impl Browse {
    /// The source shown, unless it's what's trending or the source is gone.
    pub fn source<'a>(&self, sources: &'a [Arc<dyn Source>]) -> Option<&'a Arc<dyn Source>> {
        let slug = self.source.as_deref()?;
        browsable(sources).find(|s| s.id().slug() == slug)
    }

    /// The list shown of `source`: the one last picked, else its first.
    pub fn list<'a>(&self, source: &'a dyn Source) -> Option<&'a Named> {
        let picked = self.picked.get(source.id().slug());
        let lists = source.lists();
        lists
            .iter()
            .find(|l| Some(&l.id) == picked)
            .or(lists.first())
    }

    /// The source and list shown, unless it's what's trending.
    pub fn shown(&self, sources: &[Arc<dyn Source>]) -> Option<(Arc<dyn Source>, At)> {
        let source = self.source(sources)?;
        let at = At {
            source: source.id().slug().to_string(),
            list: self.list(source.as_ref())?.id.clone(),
        };
        Some((source.clone(), at))
    }

    pub fn shelf(&self, at: &At) -> Option<&Shelf> {
        self.shelves.get(at)
    }

    /// The source's own cover for `entry`, once it's here.
    pub fn cover(&self, entry: &BrowseEntry) -> Option<&Picture> {
        let covers = self.covers.get(entry.manga.source.slug())?;
        match covers.get(entry.cover.as_deref()?)? {
            Art::Here(picture) => Some(picture),
            Art::Asked | Art::Missing => None,
        }
    }

    /// Forgets what was read of the source with this slug, or of every source: it was loaded
    /// again, and may answer differently. Its lists open at their tops.
    pub fn forget(&mut self, source: Option<&str>) {
        let gone = |slug: &str| source.is_none_or(|s| s == slug);
        self.shelves.retain(|at, _| {
            let gone = gone(&at.source);
            if gone {
                list::start_over(&at.rows_id());
            }
            !gone
        });
        self.covers.retain(|slug, _| !gone(slug));
    }

    /// Reads the list shown if nothing was read of it yet. For whenever Discover is on
    /// screen.
    pub fn start(&mut self, sources: &[Arc<dyn Source>], rt: &Handle) -> Task<Msg> {
        let Some((source, at)) = self.shown(sources) else {
            return Task::none();
        };
        if self.shelves.contains_key(&at) {
            return Task::none();
        }
        self.read(source, at, rt)
    }

    pub fn update(
        &mut self,
        msg: Msg,
        sources: &[Arc<dyn Source>],
        rt: &Handle,
    ) -> (Task<Msg>, Titles) {
        match msg {
            Msg::Tab(source) => self.source = source,
            Msg::List(list) => {
                if let Some(source) = &self.source {
                    self.picked.insert(source.clone(), list);
                }
            }
            Msg::Reload => {
                if let Some((_, at)) = self.shown(sources) {
                    self.shelves.remove(&at);
                    list::start_over(&at.rows_id());
                    if let Some(covers) = self.covers.get_mut(&at.source) {
                        covers.retain(|_, art| !matches!(art, Art::Missing));
                    }
                }
            }
            Msg::More => {
                let Some((source, at)) = self.shown(sources) else {
                    return (Task::none(), Vec::new());
                };
                let ready = self
                    .shelves
                    .get(&at)
                    .is_none_or(|s| !matches!(s.state, State::Loading(_)) && !s.listing.done());
                if ready {
                    return (self.read(source, at, rt), Vec::new());
                }
            }
            Msg::Shown(at, seen) => {
                if let Some(shelf) = self.shelves.get_mut(&at) {
                    shelf.seen = seen;
                }
            }
            Msg::Page(at, asked, result) => {
                let Some(shelf) = self.shelves.get_mut(&at) else {
                    return (Task::none(), Vec::new());
                };
                if shelf.state != State::Loading(asked) {
                    return (Task::none(), Vec::new());
                }
                match result {
                    Ok(page) => {
                        shelf.stalled = shelf.listing.add(Arc::unwrap_or_clone(page)) == 0;
                        shelf.state = State::Idle;
                    }
                    Err(e) => shelf.state = State::Failed(e),
                }
            }
            Msg::Cover(source, url, picture) => {
                let art = picture.map_or(Art::Missing, Art::Here);
                self.covers.entry(source).or_default().insert(url, art);
            }
            Msg::Open(_) => {}
        }
        self.fill(sources, rt)
    }

    /// Asks for what the list shown needs: the covers near the screen, and its next page
    /// when its end is near.
    fn fill(&mut self, sources: &[Arc<dyn Source>], rt: &Handle) -> (Task<Msg>, Titles) {
        let Some((source, at)) = self.shown(sources) else {
            return (Task::none(), Vec::new());
        };
        let Some(shelf) = self.shelves.get(&at) else {
            return (Task::none(), Vec::new());
        };
        let more = shelf.wants_more();
        let end = shelf.seen.end.min(shelf.entries().len());
        let near = shelf.entries()[shelf.seen.start.min(end)..end].to_vec();

        let mut tasks = Vec::new();
        let mut titles = Vec::new();
        let covers = self.covers.entry(at.source.clone()).or_default();
        let mut asked = covers.values().filter(|a| matches!(a, Art::Asked)).count();
        for entry in near {
            let known = entry.cover.as_deref().map(|url| (url, covers.get(url)));
            match known {
                None | Some((_, Some(Art::Missing))) => titles.push(entry.manga),
                Some((_, Some(_))) => {}
                Some((url, None)) if asked < COVERS_AT_ONCE => {
                    if self.dir.is_none() {
                        self.dir = kept::chapter_dir().map(Arc::new);
                    }
                    let Some(dir) = self.dir.clone() else {
                        titles.push(entry.manga);
                        continue;
                    };
                    asked += 1;
                    self.asked += 1;
                    covers.insert(url.to_string(), Art::Asked);
                    let file = dir.path().join(format!("{}.jpg", self.asked));
                    tasks.push(fetch_cover(source.clone(), url.to_string(), dir, file, rt));
                }
                Some((_, None)) => {}
            }
        }
        if more {
            tasks.push(self.read(source, at, rt));
        }
        (Task::batch(tasks), titles)
    }

    /// Reads the next page of the list at `at`: its first when nothing was read of it yet.
    fn read(&mut self, source: Arc<dyn Source>, at: At, rt: &Handle) -> Task<Msg> {
        self.asked += 1;
        let asked = self.asked;
        let shelf = self.shelves.entry(at.clone()).or_insert_with(Shelf::new);
        shelf.state = State::Loading(asked);
        shelf.stalled = false;
        let from = shelf.listing.next().cloned();
        let list = at.list.clone();
        let own = format!("{}: ", source.id().name());
        let job =
            rt.spawn(async move { browse::page(source.as_ref(), &list, from.as_ref()).await });
        Task::perform(job, move |page| {
            let page = page.unwrap_or_else(|e| Err(e.to_string()));
            // Shown under the source's own tab, so its name says nothing new.
            let page = page.map_err(|e| e.strip_prefix(&own).unwrap_or(&e).to_string());
            Msg::Page(at, asked, page.map(Arc::new))
        })
    }
}

fn fetch_cover(
    source: Arc<dyn Source>,
    url: String,
    dir: Arc<ChapterDir>,
    file: PathBuf,
    rt: &Handle,
) -> Task<Msg> {
    let slug = source.id().slug().to_string();
    let job = rt.spawn({
        let url = url.clone();
        async move {
            let bytes = source.fetch_cover(&url).await.ok()?;
            let picture = covers::keep_small(bytes, file).await;
            drop(dir);
            picture
        }
    });
    Task::perform(job, move |picture| {
        Msg::Cover(slug, url, picture.ok().flatten())
    })
}

#[cfg(test)]
mod tests;
