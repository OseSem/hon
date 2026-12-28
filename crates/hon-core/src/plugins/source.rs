//! `PluginSource`: a loaded plugin as a [`Source`], with everything it returns checked and
//! normalized, since plugin output is untrusted.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{anyhow, bail};
use mlua::{IntoLua, IntoLuaMulti, Lua, LuaString, MultiValue, Table, Value};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::time::Instant;

use crate::model::{
    BrowseEntry, BrowsePage, ChapterNo, ChapterRef, Cursor, Kind, MangaRef, Named, PageRef,
    SourceId,
};
use crate::plugins::host::LogSink;
use crate::plugins::host::http::{BODY_CAP, Http, RetryPolicy};
use crate::plugins::runtime::{HostConfig, LibSource, Manifest, Runtime, display_text};
use crate::plugins::settings::{self, Setting};
use crate::sources::Source;
use crate::text::ChapterText;

/// Results beyond this are dropped.
pub const MAX_SEARCH_RESULTS: usize = 2_000;
/// Results of one `browse` call beyond this are dropped.
pub const MAX_BROWSE_RESULTS: usize = 500;
/// The longest `next` a plugin may return.
pub const MAX_CURSOR: usize = 4 << 10;
/// The largest cover image hon downloads.
pub const COVER_CAP: usize = 8 << 20;
/// More chapters than this is an error.
pub const MAX_CHAPTERS: usize = 20_000;
/// More pages than this is an error.
pub const MAX_PAGES: usize = 2_000;
/// The longest string a plugin may return, except `fetch_page` bytes and `text`.
pub const MAX_STRING: usize = 64 << 10;
/// The longest HTML a novel plugin's `text` may return.
pub const MAX_TEXT: usize = 2 << 20;
/// Alternative titles beyond this are dropped.
pub const MAX_ALT_TITLES: usize = 32;
/// The most string bytes hon copies out of one call's result. Many table slots can share
/// one Lua string, so the per-string cap alone doesn't bound the copies.
pub const TEXT_BUDGET: usize = 64 << 20;
/// Longer error lines from a plugin are cut.
const MAX_ERROR_LINE: usize = 512;
const MAX_ID: usize = 64;

/// How a plugin is run.
#[derive(Clone)]
pub struct LoadOpts {
    pub retry: RetryPolicy,
    /// Wall time for each call. Loading gets [`HostConfig`]'s 5 s.
    pub deadline: Duration,
    pub log: LogSink,
    /// How long a Luau state stays loaded after its last call.
    pub idle: Duration,
    /// The values saved for the plugin's settings, by setting id. One that isn't a value the
    /// setting takes is ignored.
    pub saved: HashMap<String, String>,
}

impl Default for LoadOpts {
    fn default() -> Self {
        LoadOpts {
            retry: RetryPolicy::default(),
            deadline: Duration::from_secs(60),
            log: Arc::new(|_, _| {}),
            idle: IDLE,
            saved: HashMap::new(),
        }
    }
}

/// The most Luau states one plugin runs at once.
const STATES: usize = 4;

/// How long a state stays loaded after its last call by default. Loading one again takes
/// about a millisecond, and an idle state holds most of a megabyte.
const IDLE: Duration = Duration::from_secs(10);

/// A plugin's Luau states: up to [`STATES`] copies loaded from the same code, so its calls
/// run side by side. A state loads when a call finds every loaded one busy, and goes again
/// once it has sat unused for [`LoadOpts::idle`]. They share one `http` (cookies, headers,
/// rate limit) but not their globals.
struct Pool {
    code: Arc<str>,
    chunk_name: Arc<str>,
    libs: LibSource,
    host: HostConfig,
    /// One permit per state, loaded or not.
    permits: Semaphore,
    slots: Arc<Mutex<Slots>>,
}

struct Slots {
    slots: [Slot; STATES],
    /// Whether a task is waiting to drop idle states.
    reaping: bool,
    /// [`LoadOpts::idle`].
    idle: Duration,
}

#[derive(Default)]
struct Slot {
    state: Option<Arc<Runtime>>,
    /// Taken by a call, or loading for one.
    busy: bool,
    /// When the last call on this state ended.
    used: Option<Instant>,
}

/// A slot taken from the pool, given back when dropped, also when the call that took it is
/// dropped while its state loads.
struct Taken<'a> {
    pool: &'a Pool,
    index: usize,
    _permit: SemaphorePermit<'a>,
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        let mut slots = lock(&self.pool.slots);
        let slot = &mut slots.slots[self.index];
        slot.busy = false;
        slot.used = Some(Instant::now());
        reap_later(&self.pool.slots, &mut slots);
    }
}

fn lock(slots: &Mutex<Slots>) -> MutexGuard<'_, Slots> {
    slots.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts a task that drops each loaded state once it has been idle for a while, unless one
/// is running already. Without a tokio runtime the states stay loaded.
fn reap_later(shared: &Arc<Mutex<Slots>>, slots: &mut Slots) {
    if slots.reaping {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    slots.reaping = true;
    let idle_for = slots.idle;
    let weak = Arc::downgrade(shared);
    rt.spawn(async move {
        let mut wait = idle_for;
        loop {
            tokio::time::sleep(wait).await;
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let (idle, next) = {
                let mut slots = lock(&shared);
                let now = Instant::now();
                let mut idle = Vec::new();
                let mut next: Option<Duration> = None;
                for slot in slots
                    .slots
                    .iter_mut()
                    .filter(|s| !s.busy && s.state.is_some())
                {
                    let since = slot.used.map_or(idle_for, |at| now.duration_since(at));
                    if since >= idle_for {
                        idle.extend(slot.state.take());
                    } else {
                        let left = idle_for - since;
                        next = Some(next.map_or(left, |n| n.min(left)));
                    }
                }
                // A busy slot starts a new task when its call ends.
                if next.is_none() {
                    slots.reaping = false;
                }
                (idle, next)
            };
            // Closing a state can take a moment: not under the lock.
            drop(idle);
            match next {
                Some(n) => wait = n,
                None => return,
            }
        }
    });
}

impl Pool {
    fn slots(&self) -> MutexGuard<'_, Slots> {
        lock(&self.slots)
    }

    /// The first free loaded state; when every loaded one is busy, a new one, or once
    /// [`STATES`] are loaded, the first to come free.
    async fn take(&self) -> anyhow::Result<(Arc<Runtime>, Taken<'_>)> {
        let permit = self
            .permits
            .acquire()
            .await
            .expect("the pool never closes its semaphore");
        // With a permit, at most `STATES - 1` other slots are busy.
        let (index, state) = {
            let mut slots = self.slots();
            let slots = &mut slots.slots;
            let index = slots
                .iter()
                .position(|s| !s.busy && s.state.is_some())
                .or_else(|| slots.iter().position(|s| !s.busy))
                .expect("a permit leaves a slot free");
            slots[index].busy = true;
            (index, slots[index].state.clone())
        };
        let taken = Taken {
            pool: self,
            index,
            _permit: permit,
        };
        let state = match state {
            Some(state) => state,
            None => {
                let state = Arc::new(self.load().await?);
                self.slots().slots[index].state = Some(state.clone());
                state
            }
        };
        Ok((state, taken))
    }

    /// Loads another state off the async threads: running the chunk can take up to the load
    /// deadline.
    async fn load(&self) -> anyhow::Result<Runtime> {
        let (code, chunk_name) = (self.code.clone(), self.chunk_name.clone());
        let (libs, host) = (self.libs.clone(), self.host.clone());
        tokio::task::spawn_blocking(move || {
            Runtime::load(&code, &chunk_name, libs, host).map_err(|e| one_line(&chunk_name, &e))
        })
        .await
        .map_err(|e| anyhow!("{}: loading the plugin failed: {e}", self.chunk_name))?
    }
}

pub struct PluginSource {
    id: SourceId,
    manifest: Manifest,
    /// What the first state's `require`s loaded.
    required_modules: Vec<String>,
    pool: Pool,
    http: Arc<Http>,
    /// The declared settings with the values this plugin runs with.
    settings: Vec<Setting>,
    /// Covers download two at a time, so a page of them waiting for the rate limit doesn't
    /// hold up the chapters of the series someone just opened.
    covers: Semaphore,
    /// The most bytes the plugin's own `fetch_page` may return.
    page_cap: usize,
}

impl PluginSource {
    /// Loads a plugin with its own `http` client and refuses one this hon can't run. The
    /// runtime refuses a newer `api` first and cleans the manifest `name` for display.
    pub fn load(
        code: &str,
        chunk_name: &str,
        libs: LibSource,
        opts: LoadOpts,
    ) -> anyhow::Result<PluginSource> {
        let libs = libs.preload();
        let http = Arc::new(Http::new(opts.retry, BODY_CAP));
        let mut host = HostConfig::new(opts.deadline, http.clone(), opts.log);
        host.saved = Arc::new(opts.saved);
        let runtime = Runtime::load(code, chunk_name, libs.clone(), host.clone())
            .map_err(|e| one_line(chunk_name, &e))?;
        let m = &runtime.manifest;
        if !valid_id(&m.id) {
            bail!(
                "{chunk_name}: plugin field `id` must be 1 to {MAX_ID} lowercase letters, digits, \
                 `-` or `_`, starting with a letter or digit"
            );
        }
        for (field, value) in [("name", &m.name), ("lang", &m.lang)] {
            if value.len() > MAX_STRING {
                bail!("{chunk_name}: plugin field `{field}` is longer than 64 KiB");
            }
        }
        if m.lang.chars().any(char::is_control) {
            bail!("{chunk_name}: plugin field `lang` contains a control character");
        }
        let (id, manifest) = (SourceId::new(&m.id, &m.name), m.clone());
        let settings = settings::resolve(&manifest.settings, &host.saved);
        let required_modules = runtime.required_modules();
        // The first state stays for calls soon after loading and goes once idle.
        let mut slots = Slots {
            slots: Default::default(),
            reaping: false,
            idle: opts.idle,
        };
        slots.slots[0].state = Some(Arc::new(runtime));
        slots.slots[0].used = Some(Instant::now());
        let slots = Arc::new(Mutex::new(slots));
        reap_later(&slots, &mut lock(&slots));
        Ok(PluginSource {
            id,
            manifest,
            required_modules,
            pool: Pool {
                code: code.into(),
                chunk_name: chunk_name.into(),
                libs,
                host,
                permits: Semaphore::new(STATES),
                slots,
            },
            http,
            settings,
            covers: Semaphore::new(2),
            page_cap: BODY_CAP,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The modules the plugin file requires at its top level, in load order.
    pub fn required_modules(&self) -> Vec<String> {
        self.required_modules.clone()
    }

    fn name(&self) -> &str {
        self.id.name()
    }

    #[cfg(test)]
    fn loaded_states(&self) -> usize {
        let slots = self.pool.slots();
        slots.slots.iter().filter(|s| s.state.is_some()).count()
    }

    /// Calls a plugin function in a free state and hands what it returns to `read`, which
    /// runs before the state is given back. Lua errors come back as one line, without mlua's
    /// prefix or the stack traceback.
    async fn call<T>(
        &self,
        func: &str,
        arg: Arg,
        read: impl FnOnce(Value) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let (state, _taken) = self.pool.take().await?;
        let result = state
            .call::<_, Value>(func, arg)
            .await
            .map_err(|e| one_line(self.name(), &e))
            .and_then(read);
        // What the call left behind, parsed documents included, goes now rather than when
        // the state next allocates enough to step its collector.
        state.collect_garbage();
        result
    }

    fn reader(&self, func: &'static str) -> Reader<'_> {
        Reader {
            name: self.name(),
            func,
            budget: Cell::new(TEXT_BUDGET),
        }
    }

    fn manga(&self, r: &Reader, i: usize, entry: Value) -> anyhow::Result<MangaRef> {
        let t = r.table(i, entry)?;
        let what = |key| format!("{} result #{i}: `{key}`", r.func);
        let id = r.required(&what("id"), r.get(&t, "id")?, Text::Ident)?;
        let title = r.required(&what("title"), r.get(&t, "title")?, Text::Display)?;
        let url = r.required(&what("url"), r.get(&t, "url")?, Text::Ident)?;
        let alt_what = what("alt_titles");
        let alt_titles = match r.get(&t, "alt_titles")? {
            Value::Nil => Vec::new(),
            Value::Table(list) => {
                let mut alts = Vec::new();
                for j in 1..=list.raw_len().min(MAX_ALT_TITLES) {
                    let Value::String(s) = r.index(&list, j)? else {
                        return Err(r.err(format!("{alt_what} must be a list of strings")));
                    };
                    let alt = r.text(&alt_what, &s, Text::Display)?;
                    if !alt.is_empty() {
                        alts.push(alt);
                    }
                }
                alts
            }
            _ => return Err(r.err(format!("{alt_what} must be a list of strings"))),
        };
        Ok(MangaRef {
            source: self.id.clone(),
            id,
            title,
            alt_titles,
            url,
        })
    }

    /// What `browse` returned; `from` is the `next` it was called with.
    fn browse_page(&self, page: Value, from: Option<&Cursor>) -> anyhow::Result<BrowsePage> {
        let r = self.reader("browse");
        let Value::Table(page) = page else {
            return Err(r.err("`browse` must return a table with `results`"));
        };
        let results = r.get(&page, "results")?;
        if !matches!(results, Value::Table(_)) {
            return Err(r.err("`browse` must return a table whose `results` is a list"));
        }
        let entries = r
            .entries(results, MAX_BROWSE_RESULTS, true)?
            .into_iter()
            .enumerate()
            .map(|(i, entry)| {
                let cover = match &entry {
                    Value::Table(t) => r.cover(r.get(t, "cover")?)?,
                    _ => None,
                };
                let manga = self.manga(&r, i + 1, entry)?;
                Ok(BrowseEntry { manga, cover })
            })
            .collect::<anyhow::Result<_>>()?;
        // The place just read again would go round forever.
        let next = r.cursor(r.get(&page, "next")?)?.filter(|n| Some(n) != from);
        Ok(BrowsePage { entries, next })
    }

    /// `number` is `None` when it doesn't parse, or a novel's chapter has none.
    fn chapter(&self, r: &Reader, i: usize, entry: Value) -> anyhow::Result<Listed> {
        let t = r.table(i, entry)?;
        let what = |key| format!("chapters result #{i}: `{key}`");
        let id = r.required(&what("id"), r.get(&t, "id")?, Text::Ident)?;
        let number = match r.get(&t, "number")? {
            Value::String(s) => r.number(&s)?,
            v @ (Value::Integer(_) | Value::Number(_)) => lua_number(&v),
            Value::Nil if self.kind() == Kind::Novel => None,
            _ => {
                return Err(r.err(format!("{} must be a string or a number", what("number"))));
            }
        };
        let volume = match r.get(&t, "volume")? {
            _ if self.kind() == Kind::Manga => None,
            Value::String(s) => r.number(&s)?,
            v => lua_number(&v),
        };
        let title = match r.get(&t, "title")? {
            Value::Nil => None,
            v => Some(r.string(&what("title"), v, Text::Display)?).filter(|t| !t.is_empty()),
        };
        let published = match r.get(&t, "published")? {
            Value::Integer(secs) => jiff::Timestamp::from_second(secs).ok(),
            _ => None,
        };
        Ok(Listed {
            id,
            volume: volume.as_deref().and_then(ChapterNo::parse),
            number: number.as_deref().and_then(ChapterNo::parse),
            title,
            published,
        })
    }

    fn chapter_table(&self, chapter: &ChapterRef) -> Arg {
        let mut fields = vec![
            ("id", Some(chapter.id.clone())),
            ("number", Some(chapter.number.value().to_string())),
            ("title", chapter.title.clone()),
        ];
        if let Some(volume) = chapter.number.volume() {
            fields.push(("volume", Some(volume.to_string())));
        }
        Arg::Table(fields)
    }
}

#[async_trait::async_trait]
impl Source for PluginSource {
    fn id(&self) -> SourceId {
        self.id.clone()
    }

    fn language(&self) -> Option<&str> {
        Some(&self.manifest.lang)
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<MangaRef>> {
        self.call("search", Arg::Query(query.to_string()), |list| {
            let r = self.reader("search");
            let entries = r.entries(list, MAX_SEARCH_RESULTS, true)?;
            entries
                .into_iter()
                .enumerate()
                .map(|(i, entry)| self.manga(&r, i + 1, entry))
                .collect()
        })
        .await
    }

    async fn chapters(&self, manga: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
        let arg = Arg::Table(vec![
            ("id", Some(manga.id.clone())),
            ("title", Some(manga.title.clone())),
            ("url", Some(manga.url.clone())),
        ]);
        let mut listed = self
            .call("chapters", arg, |list| {
                let r = self.reader("chapters");
                let entries = r.entries(list, MAX_CHAPTERS, false)?;
                entries
                    .into_iter()
                    .enumerate()
                    .map(|(i, entry)| self.chapter(&r, i + 1, entry))
                    .collect::<anyhow::Result<Vec<_>>>()
            })
            .await?;
        if self.kind() == Kind::Novel {
            number_novel(&mut listed);
        }
        let mut chapters: Vec<ChapterRef> = listed
            .into_iter()
            .filter_map(|c| {
                let number = c.number?;
                Some(ChapterRef {
                    source: self.id.clone(),
                    id: c.id,
                    number: c.volume.map_or(number, |v| number.in_volume(v)),
                    title: c.title,
                    published: c.published,
                })
            })
            .collect();
        // A stable sort keeps the first of each number first, and dedup keeps the first.
        chapters.sort_by_key(|c| c.number);
        chapters.dedup_by_key(|c| c.number);
        Ok(chapters)
    }

    async fn pages(&self, chapter: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
        if self.kind() == Kind::Novel {
            bail!("{}: a novel has text, not pages", self.name());
        }
        self.call("pages", self.chapter_table(chapter), |list| {
            let r = self.reader("pages");
            let entries = r.entries(list, MAX_PAGES, false)?;
            entries
                .into_iter()
                .enumerate()
                .map(|(i, entry)| {
                    let url =
                        r.required(&format!("pages result #{i}", i = i + 1), entry, Text::Ident)?;
                    Ok(PageRef { url })
                })
                .collect()
        })
        .await
    }

    fn kind(&self) -> Kind {
        self.manifest.kind
    }

    async fn text(&self, chapter: &ChapterRef) -> anyhow::Result<ChapterText> {
        if self.kind() == Kind::Manga {
            bail!("{}: this source has pages, not text", self.name());
        }
        let html = self
            .call("text", self.chapter_table(chapter), |value| {
                let r = self.reader("text");
                let Value::String(html) = value else {
                    return Err(r.err("`text` must return a string"));
                };
                let html = html.as_bytes();
                if html.len() > MAX_TEXT {
                    return Err(r.err(format!("`text` returned more than {} MiB", MAX_TEXT >> 20)));
                }
                match std::str::from_utf8(&html) {
                    Ok(html) => Ok(html.to_string()),
                    Err(_) => Err(r.err("`text` must return valid UTF-8")),
                }
            })
            .await?;
        let text = tokio::task::spawn_blocking(move || ChapterText::from_html(&html))
            .await?
            .map_err(|e| anyhow!("{}: {e}", self.name()))?;
        // Not an empty chapter: more likely the site changed, or wants a login.
        if text.blocks.is_empty() {
            bail!("{}: the chapter has no text", self.name());
        }
        Ok(text)
    }

    /// The plugin's own `fetch_page` if it has one, else a GET with its headers. The GET
    /// doesn't enter Lua, so page downloads don't wait for a free state.
    async fn fetch_page(&self, page: &PageRef) -> anyhow::Result<Vec<u8>> {
        if !self.manifest.has_fetch_page {
            return self
                .http
                .fetch_bytes(&page.url, None)
                .await
                .map_err(|e| one_line(self.name(), &e));
        }
        let arg = Arg::Table(vec![("url", Some(page.url.clone()))]);
        self.call("fetch_page", arg, |value| {
            let Value::String(bytes) = value else {
                bail!("{}: `fetch_page` must return a string", self.name());
            };
            let bytes = bytes.as_bytes();
            if bytes.len() > self.page_cap {
                bail!(
                    "{}: `fetch_page` returned more than {} bytes",
                    self.name(),
                    self.page_cap
                );
            }
            Ok(bytes.to_vec())
        })
        .await
    }

    fn lists(&self) -> &[Named] {
        &self.manifest.lists
    }

    async fn browse(&self, list: &str, from: Option<&Cursor>) -> anyhow::Result<BrowsePage> {
        let lists = &self.manifest.lists;
        if !lists.iter().any(|l| l.id == list) {
            let ids: Vec<&str> = lists.iter().map(|l| l.id.as_str()).collect();
            match ids[..] {
                [] => bail!("{}: the plugin has no lists to browse", self.name()),
                _ => bail!(
                    "{}: no list `{list}`; it has {}",
                    self.name(),
                    ids.join(", ")
                ),
            }
        }
        let arg = Arg::Browse(list.to_string(), from.cloned());
        self.call("browse", arg, |page| self.browse_page(page, from))
            .await
    }

    /// A GET with the plugin's headers, under its rate limit. Never the plugin's own
    /// `fetch_page`, which is for pages.
    async fn fetch_cover(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        let _turn = self.covers.acquire().await?;
        self.http
            .fetch_bytes(url, Some(COVER_CAP))
            .await
            .map_err(|e| one_line(self.name(), &e))
    }

    fn settings(&self) -> &[Setting] {
        &self.settings
    }
}

/// A chapter as the plugin listed it.
struct Listed {
    id: String,
    volume: Option<ChapterNo>,
    number: Option<ChapterNo>,
    title: Option<String>,
    published: Option<jiff::Timestamp>,
}

/// Numbers the chapters of a novel that came without one (prologues, side stories) by their
/// place: 0.01 past the chapter before them in their volume, so they sort between that one and
/// the next. When none has a number, they count up from 1.
fn number_novel(listed: &mut [Listed]) {
    let volume = |c: &Listed| c.volume.map(|v| v.value().to_bits());
    let numbered = || listed.iter().filter_map(|c| Some((c.volume, c.number?)));
    // Sites list the newest first as often as the oldest.
    let place = |(v, n): (Option<ChapterNo>, ChapterNo)| v.map_or(n, |v| n.in_volume(v));
    let volumes = || listed.iter().filter_map(|c| c.volume);
    let newest_first = match (numbered().next(), numbered().next_back()) {
        (Some(first), Some(last)) if place(first) != place(last) => place(first) > place(last),
        _ => volumes().next() > volumes().next_back(),
    };
    let order: Vec<usize> = match newest_first {
        true => (0..listed.len()).rev().collect(),
        false => (0..listed.len()).collect(),
    };

    let has_numbers: HashSet<Option<u64>> = listed
        .iter()
        .filter(|c| c.number.is_some())
        .map(volume)
        .collect();
    let mut used: HashSet<(Option<u64>, ChapterNo)> = listed
        .iter()
        .filter_map(|c| Some((volume(c), c.number?)))
        .collect();
    let mut last: HashMap<Option<u64>, ChapterNo> = HashMap::new();
    for i in order {
        let volume = volume(&listed[i]);
        let number = listed[i].number.unwrap_or_else(|| {
            // In hundredths, so adding up doesn't drift, and far from where a plugin's
            // number could overflow it.
            let step = if has_numbers.contains(&volume) {
                1
            } else {
                100
            };
            let mut at = match last.get(&volume) {
                Some(n) => (n.value() * 100.0).round().min(1e15) as u64 + step,
                None if step == 1 => 0,
                None => step,
            };
            loop {
                let number = ChapterNo::parse(&(at as f64 / 100.0).to_string())
                    .expect("hundredths are a chapter number");
                if used.insert((volume, number)) {
                    return number;
                }
                at += step;
            }
        });
        last.insert(volume, number);
        listed[i].number = Some(number);
    }
}

/// Whether a string is shown to the user or used as an identifier.
#[derive(Clone, Copy)]
enum Text {
    /// Control characters become spaces (see [`display_text`]).
    Display,
    /// Control characters are an error.
    Ident,
}

/// Reads one call's result with raw access: the call's deadline has passed, so a
/// metamethod would fail. Every string copied out counts against [`TEXT_BUDGET`].
struct Reader<'a> {
    name: &'a str,
    func: &'static str,
    budget: Cell<usize>,
}

impl Reader<'_> {
    fn err(&self, msg: impl std::fmt::Display) -> anyhow::Error {
        anyhow!("{}: {msg}", self.name)
    }

    fn lua_err(&self, e: mlua::Error) -> anyhow::Error {
        one_line(self.name, &e.into())
    }

    fn get(&self, t: &Table, key: &str) -> anyhow::Result<Value> {
        t.raw_get(key).map_err(|e| self.lua_err(e))
    }

    fn index(&self, t: &Table, i: usize) -> anyhow::Result<Value> {
        t.raw_get(i).map_err(|e| self.lua_err(e))
    }

    /// The entries of the returned list, the first `cap` if `truncate`, else an error past it.
    fn entries(&self, list: Value, cap: usize, truncate: bool) -> anyhow::Result<Vec<Value>> {
        let func = self.func;
        let Value::Table(list) = list else {
            return Err(self.err(format!("`{func}` must return a list")));
        };
        let len = list.raw_len();
        if len > cap && !truncate {
            return Err(self.err(format!(
                "`{func}` returned {len} entries; the limit is {cap}"
            )));
        }
        (1..=len.min(cap)).map(|i| self.index(&list, i)).collect()
    }

    fn table(&self, i: usize, entry: Value) -> anyhow::Result<Table> {
        match entry {
            Value::Table(t) => Ok(t),
            _ => Err(self.err(format!("{} result #{i} must be a table", self.func))),
        }
    }

    /// Counts `len` bytes against the budget.
    fn spend(&self, len: usize) -> anyhow::Result<()> {
        let left = self.budget.get();
        if len > left {
            return Err(self.err(format!("`{}` returned more than 64 MiB of text", self.func)));
        }
        self.budget.set(left - len);
        Ok(())
    }

    /// A non-empty string; `what` names it in errors.
    fn required(&self, what: &str, v: Value, kind: Text) -> anyhow::Result<String> {
        let s = self.string(what, v, kind)?;
        if s.is_empty() {
            return Err(self.err(format!("{what} must not be empty")));
        }
        Ok(s)
    }

    fn string(&self, what: &str, v: Value, kind: Text) -> anyhow::Result<String> {
        match v {
            Value::String(s) => self.text(what, &s, kind),
            _ => Err(self.err(format!("{what} must be a string"))),
        }
    }

    /// A copy of `s`: UTF-8, at most [`MAX_STRING`] bytes, and safe to print.
    fn text(&self, what: &str, s: &LuaString, kind: Text) -> anyhow::Result<String> {
        let bytes = s.as_bytes();
        if bytes.len() > MAX_STRING {
            return Err(self.err(format!("{what} is longer than 64 KiB")));
        }
        self.spend(bytes.len())?;
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Err(self.err(format!("{what} must be valid UTF-8")));
        };
        match kind {
            Text::Display => Ok(display_text(text)),
            Text::Ident if text.chars().any(char::is_control) => {
                Err(self.err(format!("{what} contains a control character")))
            }
            Text::Ident => Ok(text.to_string()),
        }
    }

    /// An entry's `cover`: an absolute http or https URL. Anything else is no cover, since a
    /// title is worth listing without one.
    fn cover(&self, v: Value) -> anyhow::Result<Option<String>> {
        let Value::String(s) = v else {
            return Ok(None);
        };
        let bytes = s.as_bytes();
        if bytes.len() > MAX_STRING {
            return Ok(None);
        }
        self.spend(bytes.len())?;
        let url = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|s| reqwest::Url::parse(s).ok())
            .filter(|u| matches!(u.scheme(), "http" | "https"));
        Ok(url.map(String::from))
    }

    /// `next`: a string or a whole number. `nil` and `json.null` end the list.
    fn cursor(&self, v: Value) -> anyhow::Result<Option<Cursor>> {
        let what = "browse: `next`";
        match v {
            Value::Nil => Ok(None),
            v if v.is_null() => Ok(None),
            Value::Integer(n) => Ok(Some(Cursor::Number(n))),
            // Past 2^53 a Lua number can't tell neighbours apart.
            Value::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => {
                Ok(Some(Cursor::Number(n as i64)))
            }
            Value::String(s) if s.as_bytes().len() > MAX_CURSOR => {
                Err(self.err(format!("{what} is longer than 4 KiB")))
            }
            v @ Value::String(_) => self
                .required(what, v, Text::Ident)
                .map(|s| Some(Cursor::Text(s))),
            _ => Err(self.err(format!("{what} must be a string or a whole number"))),
        }
    }

    /// A chapter number given as a string; `None` (the chapter is dropped) when it can't be
    /// one. Counts against the budget, since parsing reads it all.
    fn number(&self, s: &LuaString) -> anyhow::Result<Option<String>> {
        let bytes = s.as_bytes();
        if bytes.len() > MAX_STRING {
            return Ok(None);
        }
        self.spend(bytes.len())?;
        Ok(std::str::from_utf8(&bytes).ok().map(str::to_string))
    }
}

/// Stands in for a plugin that failed to load: every call fails with why.
pub struct BrokenSource {
    id: SourceId,
    reason: String,
    kind: Kind,
}

impl BrokenSource {
    pub fn new(id: SourceId, reason: impl Into<String>) -> BrokenSource {
        BrokenSource {
            id,
            reason: reason.into(),
            kind: Kind::Manga,
        }
    }

    pub fn with_kind(self, kind: Kind) -> BrokenSource {
        BrokenSource { kind, ..self }
    }
}

#[async_trait::async_trait]
impl Source for BrokenSource {
    fn id(&self) -> SourceId {
        self.id.clone()
    }

    async fn search(&self, _: &str) -> anyhow::Result<Vec<MangaRef>> {
        bail!("{}", self.reason)
    }

    async fn chapters(&self, _: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
        bail!("{}", self.reason)
    }

    async fn pages(&self, _: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
        bail!("{}", self.reason)
    }

    async fn fetch_page(&self, _: &PageRef) -> anyhow::Result<Vec<u8>> {
        bail!("{}", self.reason)
    }

    fn kind(&self) -> Kind {
        self.kind
    }

    async fn text(&self, _: &ChapterRef) -> anyhow::Result<ChapterText> {
        bail!("{}", self.reason)
    }
}

/// What a plugin function is called with: the search query, the list to browse and where
/// from, or a table whose `None` fields are nil.
enum Arg {
    Query(String),
    Browse(String, Option<Cursor>),
    Table(Vec<(&'static str, Option<String>)>),
}

impl IntoLuaMulti for Arg {
    fn into_lua_multi(self, lua: &Lua) -> mlua::Result<MultiValue> {
        match self {
            Arg::Query(q) => q.into_lua_multi(lua),
            Arg::Browse(list, from) => {
                let from = match from {
                    None => Value::Nil,
                    Some(Cursor::Text(s)) => s.into_lua(lua)?,
                    Some(Cursor::Number(n)) => Value::Number(n as f64),
                };
                (list, from).into_lua_multi(lua)
            }
            Arg::Table(fields) => {
                let table = lua.create_table()?;
                for (key, value) in fields {
                    table.raw_set(key, value)?;
                }
                table.into_lua_multi(lua)
            }
        }
    }
}

/// `"<prefix>: <line>"`: the first line of an error from the runtime, without mlua's
/// `runtime error:` or the stack traceback, safe to print and at most [`MAX_ERROR_LINE`]
/// bytes.
fn one_line(prefix: &str, e: &anyhow::Error) -> anyhow::Error {
    let full = format!("{e:#}");
    let msg = full
        .strip_prefix(prefix)
        .and_then(|m| m.strip_prefix(": "))
        .unwrap_or(&full);
    let mut line = msg.lines().next().unwrap_or_default().trim();
    while let Some(rest) = line.strip_prefix("runtime error: ") {
        line = rest;
    }
    let mut line = display_text(line);
    if line.len() > MAX_ERROR_LINE {
        let mut cut = MAX_ERROR_LINE;
        while !line.is_char_boundary(cut) {
            cut -= 1;
        }
        line.truncate(cut);
    }
    if line.is_empty() {
        line = "the plugin raised an error".to_string();
    }
    anyhow!("{prefix}: {line}")
}

/// A Lua number written the shortest way that reads back the same (`10`, `10.5`); `None`
/// for NaN and infinities.
fn lua_number(v: &Value) -> Option<String> {
    match *v {
        Value::Integer(n) => Some(n.to_string()),
        Value::Number(n) if n.is_finite() => Some(n.to_string()),
        _ => None,
    }
}

/// `^[a-z0-9][a-z0-9_-]{0,63}$`: the id becomes a file name.
pub(crate) fn valid_id(id: &str) -> bool {
    let lower_or_digit = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    match id.as_bytes().split_first() {
        Some((first, rest)) => {
            id.len() <= MAX_ID
                && lower_or_digit(first)
                && rest
                    .iter()
                    .all(|b| lower_or_digit(b) || *b == b'-' || *b == b'_')
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    const DEFAULT_FUNCTIONS: &str = r#"
        search = function(query) return {} end,
        chapters = function(manga) return {} end,
        pages = function(chapter) return {} end,
    "#;

    /// A plugin "t" named "T" with `fields`, where `BASE` is replaced by `base`.
    fn code(base: &str, fields: &str) -> String {
        format!(
            r#"local BASE = "{base}"
            return {{
                id = "t", name = "T", lang = "en", api = 1, requests_per_second = 50,
                {fields}
            }}"#
        )
    }

    fn no_libs() -> LibSource {
        LibSource::Dir(PathBuf::from("/nonexistent"))
    }

    fn fast_opts() -> LoadOpts {
        LoadOpts {
            retry: RetryPolicy {
                retries: 3,
                backoff: [Duration::from_millis(1); 3],
                max_wait: Duration::from_secs(60),
            },
            ..LoadOpts::default()
        }
    }

    fn load(base: &str, fields: &str) -> PluginSource {
        PluginSource::load(&code(base, fields), "t.lua", no_libs(), fast_opts()).unwrap()
    }

    fn load_err(code: &str) -> String {
        match PluginSource::load(code, "t.lua", no_libs(), fast_opts()) {
            Ok(_) => panic!("expected the plugin to fail to load"),
            Err(e) => e.to_string(),
        }
    }

    fn manga(source: &PluginSource, id: &str) -> MangaRef {
        MangaRef {
            source: source.id(),
            id: id.to_string(),
            title: "M".to_string(),
            alt_titles: Vec::new(),
            url: format!("https://example.com/{id}"),
        }
    }

    fn chapter(source: &PluginSource, id: &str) -> ChapterRef {
        ChapterRef {
            source: source.id(),
            id: id.to_string(),
            number: ChapterNo::parse("1").unwrap(),
            title: None,
            published: None,
        }
    }

    fn numbers(chapters: &[ChapterRef]) -> Vec<String> {
        chapters.iter().map(|c| c.number.to_string()).collect()
    }

    fn html(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/html")
            .set_body_string(body)
    }

    const SITE_PLUGIN: &str = r##"
        search = function(query)
            local doc = html.parse(http.get(BASE .. "/search", { query = { q = query } }).body)
            local out = {}
            for _, a in doc:select("#r a") do
                table.insert(out, {
                    id = a:attr("href"), title = a:text(), url = BASE .. a:attr("href"),
                    alt_titles = { a:attr("data-alt") },
                })
            end
            return out
        end,
        chapters = function(manga)
            local doc = html.parse(http.get(BASE .. manga.id).body)
            local out = {}
            for _, li in doc:select("li") do
                table.insert(out, {
                    id = li:attr("data-id"), number = li:attr("data-n"), title = li:text(),
                })
            end
            return out
        end,
        pages = function(chapter)
            local doc = html.parse(http.get(BASE .. "/chapter/" .. chapter.id).body)
            local out = {}
            for _, img in doc:select("img") do table.insert(out, img:attr("src")) end
            return out
        end,
    "##;

    #[tokio::test]
    async fn search_chapters_pages_roundtrip() {
        let server = MockServer::start().await;
        Mock::given(path("/search"))
            .and(query_param("q", "one"))
            .respond_with(html(
                r##"<div id="r"><a href="/manga/one" data-alt="Uno">One</a></div>"##,
            ))
            .mount(&server)
            .await;
        Mock::given(path("/manga/one"))
            .respond_with(html(
                r#"<ul>
                    <li data-id="c2" data-n="2">Two</li>
                    <li data-id="c1" data-n="1">One</li>
                    <li data-id="c15" data-n="1.5"> </li>
                    <li data-id="c1b" data-n="1">One again</li>
                </ul>"#,
            ))
            .mount(&server)
            .await;
        Mock::given(path("/chapter/c1"))
            .respond_with(html(
                r#"<img src="https://img/1.png"><img src="https://img/2.png"><img src="https://img/3.png">"#,
            ))
            .mount(&server)
            .await;
        let source = load(&server.uri(), SITE_PLUGIN);
        assert_eq!(source.id().slug(), "t");
        assert_eq!(source.id().name(), "T");

        let results = source.search("one").await.unwrap();
        assert_eq!(
            results,
            vec![MangaRef {
                source: SourceId::new("t", "T"),
                id: "/manga/one".to_string(),
                title: "One".to_string(),
                alt_titles: vec!["Uno".to_string()],
                url: format!("{}/manga/one", server.uri()),
            }]
        );
        assert_eq!(results[0].source.slug(), "t");

        let chapters = source.chapters(&results[0]).await.unwrap();
        assert_eq!(numbers(&chapters), ["1", "1.5", "2"]);
        let ids: Vec<_> = chapters.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["c1", "c15", "c2"]);
        assert_eq!(chapters[0].title.as_deref(), Some("One"));
        assert_eq!(chapters[1].title, None, "a blank title is no title");
        assert!(chapters.iter().all(|c| c.source.slug() == "t"));

        let pages = source.pages(&chapters[0]).await.unwrap();
        let urls: Vec<_> = pages.iter().map(|p| p.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://img/1.png",
                "https://img/2.png",
                "https://img/3.png"
            ]
        );
    }

    #[tokio::test]
    async fn plugin_receives_manga_and_chapter_fields() {
        let source = load(
            "",
            r#"
            search = function(query) return {} end,
            chapters = function(manga)
                return { { id = manga.id .. "|" .. manga.title .. "|" .. manga.url, number = 1 } }
            end,
            pages = function(chapter)
                return { chapter.id .. "|" .. chapter.number .. "|" .. tostring(chapter.title) }
            end,
            "#,
        );
        let chapters = source.chapters(&manga(&source, "m")).await.unwrap();
        assert_eq!(chapters[0].id, "m|M|https://example.com/m");
        let mut ch = chapter(&source, "c");
        ch.number = ChapterNo::parse("10.5").unwrap();
        ch.title = Some("Ten".to_string());
        let pages = source.pages(&ch).await.unwrap();
        assert_eq!(pages[0].url, "c|10.5|Ten");
        ch.title = None;
        let pages = source.pages(&ch).await.unwrap();
        assert_eq!(pages[0].url, "c|10.5|nil");
    }

    fn load_novel(chapters: &str, text: &str) -> PluginSource {
        let code = format!(
            r#"return {{
                id = "t", name = "T", lang = "en", api = 3, kind = "novel",
                search = function() return {{}} end,
                chapters = function() return {{ {chapters} }} end,
                text = function(chapter) {text} end,
            }}"#
        );
        PluginSource::load(&code, "t.lua", no_libs(), fast_opts()).unwrap()
    }

    #[tokio::test]
    async fn a_novel_source_can_have_lists_and_settings_too() {
        let code = r#"return {
            id = "t", name = "T", lang = "en", api = 3, kind = "novel",
            lists = { { id = "new", name = "New" } },
            settings = { { id = "notes", type = "switch", name = "Notes", default = true } },
            browse = function() return { results = { { id = "n", title = "N", url = "u" } } } end,
            search = function() return {} end,
            chapters = function() return {} end,
            text = function() return "<p>Hi</p>" end,
        }"#;
        let source = PluginSource::load(code, "t.lua", no_libs(), fast_opts()).unwrap();
        assert_eq!((source.lists().len(), source.settings().len()), (1, 1));
        let page = source.browse("new", None).await.unwrap();
        assert_eq!(page.entries[0].manga.title, "N");
        assert_eq!(source.kind(), Kind::Novel);
    }

    #[tokio::test]
    async fn a_novels_text_comes_back_as_blocks() {
        let source = load_novel(
            "",
            r#"return "<h1>" .. chapter.id .. "|" .. chapter.number .. "|"
                .. tostring(chapter.volume) .. "</h1><p>Hi</p>""#,
        );
        assert_eq!(source.kind(), Kind::Novel);
        let mut ch = chapter(&source, "c");
        let first = |t: ChapterText| t.blocks[0].text();
        assert_eq!(first(source.text(&ch).await.unwrap()), "c|1|nil");
        ch.number = ChapterNo::parse_key("3:7.5").unwrap();
        assert_eq!(first(source.text(&ch).await.unwrap()), "c|7.5|3");
        assert!(source.pages(&ch).await.is_err());

        let manga = load("", DEFAULT_FUNCTIONS);
        let err = manga.text(&chapter(&manga, "c")).await.unwrap_err();
        assert_eq!(err.to_string(), "T: this source has pages, not text");
    }

    #[tokio::test]
    async fn unusable_text_is_refused() {
        for (text, wanted) in [
            ("return nil", "T: `text` must return a string"),
            (r#"return "\xff""#, "T: `text` must return valid UTF-8"),
            (
                r#"return string.rep("a", 2 * 1024 * 1024 + 1)"#,
                "T: `text` returned more than 2 MiB",
            ),
            (r#"return "<p> </p>""#, "T: the chapter has no text"),
            (r#"error("log in first", 0)"#, "T: log in first"),
        ] {
            let source = load_novel("", text);
            let err = source.text(&chapter(&source, "c")).await.unwrap_err();
            assert_eq!(err.to_string(), wanted);
        }
    }

    #[tokio::test]
    async fn a_novels_chapters_are_numbered_by_their_place() {
        let listed = async |chapters: &str| -> Vec<String> {
            let source = load_novel(chapters, "");
            let chapters = source.chapters(&manga(&source, "m")).await.unwrap();
            chapters
                .iter()
                .map(|c| format!("{} {}", c.number, c.id))
                .collect()
        };
        let oldest_first = r#"
            { id = "pro" }, { id = "one", number = 1 }, { id = "side", number = "Extra" },
            { id = "side2" }, { id = "two", number = "2" }, { id = "after" }"#;
        let wanted = [
            "0 pro",
            "1 one",
            "1.01 side",
            "1.02 side2",
            "2 two",
            "2.01 after",
        ];
        assert_eq!(listed(oldest_first).await, wanted);
        let newest_first = r#"
            { id = "after" }, { id = "two", number = "2" }, { id = "side2" },
            { id = "side", number = "Extra" }, { id = "one", number = 1 }, { id = "pro" }"#;
        assert_eq!(listed(newest_first).await, wanted);

        assert_eq!(
            listed(
                r#"{ id = "x", volume = "none yet", number = 5 },
                { id = "2b", volume = 2, number = 1 }, { id = "2a", volume = 2 },
                { id = "1b", volume = "1", number = 1 }, { id = "1a", volume = 1 }"#
            )
            .await,
            ["1:0 1a", "1:1 1b", "2:0 2a", "2:1 2b", "5 x"]
        );
        assert_eq!(
            listed(r#"{ id = "a" }, { id = "b" }, { id = "c" }"#).await,
            ["1 a", "2 b", "3 c"]
        );
        assert_eq!(
            listed(r#"{ id = "pro" }, { id = "zero", number = 0 }, { id = "x", number = 0.01 }"#)
                .await,
            ["0 zero", "0.01 x", "0.02 pro"],
            "a number taken already isn't given twice"
        );
        let huge = format!(
            r#"{{ id = "a", number = "{}" }}, {{ id = "b" }}"#,
            "9".repeat(30)
        );
        assert_eq!(listed(&huge).await.len(), 2);
    }

    #[tokio::test]
    async fn default_fetch_page_sends_manifest_headers() {
        let server = MockServer::start().await;
        let referer = format!("{}/", server.uri());
        Mock::given(method("GET"))
            .and(path("/p.png"))
            .and(header("referer", referer.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"image".to_vec()))
            .mount(&server)
            .await;
        let fields = format!(r#"headers = {{ Referer = BASE .. "/" }}, {DEFAULT_FUNCTIONS}"#);
        let source = load(&server.uri(), &fields);
        let page = PageRef {
            url: format!("{}/p.png", server.uri()),
        };
        assert_eq!(source.fetch_page(&page).await.unwrap(), b"image");

        let bare = load(&server.uri(), DEFAULT_FUNCTIONS);
        let err = bare.fetch_page(&page).await.unwrap_err().to_string();
        assert!(err.starts_with("T: "), "{err}");
        assert!(err.contains("404"), "{err}");
    }

    #[tokio::test]
    async fn custom_fetch_page_used_when_defined() {
        let fields = format!(
            r#"{DEFAULT_FUNCTIONS}
            fetch_page = function(page)
                if page.url ~= "https://img/p.png" then error("wrong url " .. page.url) end
                return "\x89PNG"
            end,"#
        );
        let source = load("", &fields);
        let page = PageRef {
            url: "https://img/p.png".to_string(),
        };
        assert_eq!(source.fetch_page(&page).await.unwrap(), b"\x89PNG");

        let source = load(
            "",
            &format!("{DEFAULT_FUNCTIONS} fetch_page = function() return 1 end,"),
        );
        let err = source.fetch_page(&page).await.unwrap_err().to_string();
        assert_eq!(err, "T: `fetch_page` must return a string");
    }

    const JUNK_PLUGIN: &str = r#"
        search = function(query)
            if query == "no url" then return { { id = "a", title = "A" } } end
            if query == "not a list" then return "nope" end
            if query == "not a table" then return { "a" } end
            if query == "bad alt" then return { { id = "a", title = "A", url = "u", alt_titles = { 1 } } } end
            return {}
        end,
        chapters = function(manga)
            if manga.id == "numbers" then
                return {
                    { id = "nan", number = 0/0 },
                    { id = "inf", number = 1e309 },
                    { id = "word", number = "Chapter 10" },
                    { id = "neg", number = -1 },
                    { id = "three", number = "3" },
                }
            elseif manga.id == "bad utf8" then
                return { { id = "a", number = "1", title = "\xff" } }
            elseif manga.id == "table title" then
                return { { id = "a", number = "1" }, { id = "b", number = "2", title = {} } }
            elseif manga.id == "no number" then
                return { { id = "a" } }
            elseif manga.id == "no id" then
                return { { number = "1" } }
            end
            return {}
        end,
        pages = function(chapter)
            if chapter.id == "table" then return { "https://img/1", {} } end
            return {}
        end,
    "#;

    #[tokio::test]
    async fn junk_output_is_dropped_or_named() {
        let source = load("", JUNK_PLUGIN);
        let chapters = source.chapters(&manga(&source, "numbers")).await.unwrap();
        assert_eq!(numbers(&chapters), ["3"]);
        assert_eq!(chapters[0].id, "three");

        let err = source
            .chapters(&manga(&source, "bad utf8"))
            .await
            .unwrap_err();
        let err = err.to_string();
        assert!(err.contains("`title`"), "{err}");
        assert!(err.starts_with("T: chapters result #1: "), "{err}");

        let err = source
            .chapters(&manga(&source, "table title"))
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "T: chapters result #2: `title` must be a string"
        );
        let err = source
            .chapters(&manga(&source, "no number"))
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "T: chapters result #1: `number` must be a string or a number"
        );
        let err = source.chapters(&manga(&source, "no id")).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "T: chapters result #1: `id` must be a string"
        );

        let err = source.search("no url").await.unwrap_err().to_string();
        assert_eq!(err, "T: search result #1: `url` must be a string");
        let err = source.search("not a list").await.unwrap_err().to_string();
        assert_eq!(err, "T: `search` must return a list");
        let err = source.search("not a table").await.unwrap_err().to_string();
        assert_eq!(err, "T: search result #1 must be a table");
        let err = source.search("bad alt").await.unwrap_err().to_string();
        assert_eq!(
            err,
            "T: search result #1: `alt_titles` must be a list of strings"
        );

        let err = source.pages(&chapter(&source, "table")).await.unwrap_err();
        assert_eq!(err.to_string(), "T: pages result #2 must be a string");
    }

    #[tokio::test]
    async fn lua_numbers_and_published_are_normalized() {
        let source = load(
            "",
            r#"
            search = function() return {} end,
            pages = function() return {} end,
            chapters = function()
                return {
                    { id = "ten", number = 10, published = 1700000000 },
                    { id = "half", number = 10.5, published = "1700000000" },
                    { id = "big", number = 1e20, published = 1.5 },
                    { id = "float ten", number = 10.0 },
                }
            end,
            "#,
        );
        let chapters = source.chapters(&manga(&source, "m")).await.unwrap();
        assert_eq!(numbers(&chapters), ["10", "10.5", "100000000000000000000"]);
        assert_eq!(chapters[0].id, "ten");
        assert_eq!(
            chapters[0].published,
            Some(jiff::Timestamp::from_second(1_700_000_000).unwrap())
        );
        assert_eq!(chapters[1].published, None, "a string date is dropped");
        assert_eq!(chapters[2].published, None, "a fractional date is dropped");
    }

    #[tokio::test]
    async fn caps_truncate_search_and_refuse_the_rest() {
        let source = load(
            "",
            r#"
            search = function()
                local out = {}
                for i = 1, 2005 do out[i] = { id = tostring(i), title = "t", url = "u" } end
                return out
            end,
            chapters = function(manga)
                local out = {}
                for i = 1, 20001 do out[i] = { id = tostring(i), number = i } end
                if manga.id == "ok" then out[20001] = nil end
                return out
            end,
            pages = function(chapter)
                if chapter.id == "long" then return { string.rep("x", 64 * 1024 + 1) } end
                local out = {}
                for i = 1, 2001 do out[i] = "u" end
                if chapter.id == "ok" then out[2001] = nil end
                return out
            end,
            "#,
        );
        let results = source.search("x").await.unwrap();
        assert_eq!(results.len(), 2000);
        assert_eq!(results[1999].id, "2000");

        let err = source.chapters(&manga(&source, "m")).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "T: `chapters` returned 20001 entries; the limit is 20000"
        );
        let chapters = source.chapters(&manga(&source, "ok")).await.unwrap();
        assert_eq!(chapters.len(), 20000);

        let err = source.pages(&chapter(&source, "c")).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "T: `pages` returned 2001 entries; the limit is 2000"
        );
        assert_eq!(
            source.pages(&chapter(&source, "ok")).await.unwrap().len(),
            2000
        );
        let err = source.pages(&chapter(&source, "long")).await.unwrap_err();
        assert_eq!(err.to_string(), "T: pages result #1 is longer than 64 KiB");
    }

    #[tokio::test]
    async fn custom_fetch_page_is_capped() {
        let fields = format!(
            r#"{DEFAULT_FUNCTIONS}
            fetch_page = function() return string.rep("x", 1024) end,"#
        );
        let mut source = load("", &fields);
        source.page_cap = 1023;
        let page = PageRef {
            url: "https://img/p.png".to_string(),
        };
        let err = source.fetch_page(&page).await.unwrap_err().to_string();
        assert_eq!(err, "T: `fetch_page` returned more than 1023 bytes");
    }

    #[tokio::test]
    async fn lua_errors_are_one_clean_line() {
        let source = load(
            "",
            r#"
            search = function() error("boom") end,
            chapters = function() local t = nil; return t.x end,
            pages = function() error("first\nsecond") end,
            "#,
        );
        let err = source.search("x").await.unwrap_err().to_string();
        assert_eq!(err, "T: t.lua:5: boom");
        let err = source.chapters(&manga(&source, "m")).await.unwrap_err();
        let err = err.to_string();
        assert!(err.starts_with("T: t.lua:6: "), "{err}");
        assert!(
            !err.contains('\n') && !err.contains("runtime error"),
            "{err}"
        );
        let err = source.pages(&chapter(&source, "c")).await.unwrap_err();
        assert_eq!(err.to_string(), "T: t.lua:7: first");
    }

    #[tokio::test]
    async fn rate_limit_text_comes_through_unchanged() {
        let server = MockServer::start().await;
        Mock::given(path("/search"))
            .respond_with(ResponseTemplate::new(429))
            .mount(&server)
            .await;
        let source = load(
            &server.uri(),
            r#"
            search = function() return { http.get(BASE .. "/search").body } end,
            chapters = function() return {} end,
            pages = function() return {} end,
            "#,
        );
        let err = source.search("x").await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "T: the site is rate limiting; try again in a few seconds"
        );
        let page = PageRef {
            url: format!("{}/search", server.uri()),
        };
        let err = source.fetch_page(&page).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "T: the site is rate limiting; try again in a few seconds"
        );
    }

    #[tokio::test]
    async fn dropped_call_leaves_plugin_usable() {
        let server = MockServer::start().await;
        Mock::given(path("/slow"))
            .respond_with(html("x").set_delay(Duration::from_secs(2)))
            .mount(&server)
            .await;
        Mock::given(path("/fast"))
            .respond_with(html("y"))
            .mount(&server)
            .await;
        let source = load(
            &server.uri(),
            r#"
            search = function(query)
                local body = http.get(BASE .. "/" .. query).body
                return { { id = body, title = body, url = body } }
            end,
            chapters = function() return {} end,
            pages = function() return {} end,
            "#,
        );
        let dropped = tokio::time::timeout(Duration::from_millis(100), source.search("slow")).await;
        assert!(dropped.is_err(), "the slow search should have timed out");
        let results = tokio::time::timeout(Duration::from_secs(5), source.search("fast"))
            .await
            .expect("the second search should not hang")
            .unwrap();
        assert_eq!(results[0].id, "y");
    }

    /// Eight results whose chapter lists each take 3 s: run one at a time they'd pass search's
    /// 20 s per-source timeout and lose groups.
    #[tokio::test]
    async fn slow_chapters_keep_every_search_group() {
        let server = MockServer::start().await;
        Mock::given(path("/chapters"))
            .respond_with(html("ok").set_delay(Duration::from_secs(3)))
            .mount(&server)
            .await;
        let fields = r#"
            search = function(query)
                local titles = { "Alpha One", "Beta Two", "Gamma Three", "Delta Four",
                                 "Eps Five", "Zeta Six", "Eta Seven", "Theta Eight" }
                local out = {}
                for i, t in titles do
                    table.insert(out, { id = tostring(i), title = t, url = "u" .. i })
                end
                return out
            end,
            chapters = function(manga)
                http.get(BASE .. "/chapters", { query = { m = manga.id } })
                return { { id = "c", number = "1" } }
            end,
            pages = function() return {} end,
        "#;
        let source: Arc<dyn Source> = Arc::new(load(&server.uri(), fields));
        let start = std::time::Instant::now();
        let outcome = crate::search::search_all(&[source], "a").await;
        let took = start.elapsed();
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert_eq!(outcome.groups.len(), 8);
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    /// One state loads with the plugin; more load only while every loaded one is busy, up
    /// to four.
    #[tokio::test]
    async fn states_load_on_demand_up_to_four() {
        let server = MockServer::start().await;
        Mock::given(path("/slow"))
            .respond_with(html("x").set_delay(Duration::from_millis(300)))
            .mount(&server)
            .await;
        let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = loads.clone();
        let opts = LoadOpts {
            log: Arc::new(move |_, msg| {
                if msg == "loaded" {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }),
            ..fast_opts()
        };
        let fields = r#"
            search = function(query)
                http.get(BASE .. "/slow")
                return {}
            end,
            chapters = function() return {} end,
            pages = function() return {} end,
        "#;
        let code = format!(r#"log.debug("loaded") {}"#, code(&server.uri(), fields));
        let source = PluginSource::load(&code, "t.lua", no_libs(), opts).unwrap();
        let count = || loads.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(count(), 1);
        source.search("a").await.unwrap();
        source.search("a").await.unwrap();
        assert_eq!(count(), 1, "calls one after another share the first state");

        let start = std::time::Instant::now();
        let calls = (0..8).map(|_| source.search("a"));
        for result in futures::future::join_all(calls).await {
            result.unwrap();
        }
        assert_eq!(count(), 4);
        let took = start.elapsed();
        assert!(took < Duration::from_millis(1200), "{took:?}");
    }

    /// Every state goes once idle, the first one too, and a later call loads one again.
    #[tokio::test]
    async fn idle_states_go_and_load_again() {
        let server = MockServer::start().await;
        Mock::given(path("/slow"))
            .respond_with(html("x").set_delay(Duration::from_millis(200)))
            .mount(&server)
            .await;
        let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = loads.clone();
        let opts = LoadOpts {
            log: Arc::new(move |_, msg| {
                if msg == "loaded" {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }),
            idle: Duration::from_millis(300),
            ..fast_opts()
        };
        let fields = r#"
            search = function(query)
                if query == "slow" then http.get(BASE .. "/slow") end
                return { { id = query, title = query, url = query } }
            end,
            chapters = function() return {} end,
            pages = function() return {} end,
        "#;
        let code = format!(r#"log.debug("loaded") {}"#, code(&server.uri(), fields));
        let source = PluginSource::load(&code, "t.lua", no_libs(), opts).unwrap();
        let count = || loads.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(source.loaded_states(), 1);

        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(source.loaded_states(), 0, "the first state goes unused");
        assert_eq!(source.search("a").await.unwrap()[0].id, "a");
        assert_eq!((count(), source.loaded_states()), (2, 1));

        let calls = (0..4).map(|_| source.search("slow"));
        for result in futures::future::join_all(calls).await {
            assert_eq!(result.unwrap()[0].id, "slow");
        }
        assert_eq!((count(), source.loaded_states()), (5, 4));
        // Used again before it went: stays, while the other three go.
        tokio::time::sleep(Duration::from_millis(200)).await;
        source.search("b").await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(source.loaded_states(), 1);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(source.loaded_states(), 0);
        assert_eq!(source.search("c").await.unwrap()[0].id, "c");
        assert_eq!(count(), 6);
    }

    /// A call's garbage, a parsed document among it, is collected when the call ends.
    #[tokio::test]
    async fn calls_leave_no_documents_behind() {
        let source = load(
            "",
            r#"
            search = function(query)
                local nodes = html.held()
                html.parse("<p>x</p>"):select_one("p")
                return { { id = tostring(nodes), title = "t", url = "u" } }
            end,
            chapters = function() return {} end,
            pages = function() return {} end,
            "#,
        );
        for _ in 0..3 {
            assert_eq!(source.search("a").await.unwrap()[0].id, "0");
        }
    }

    /// Verified libs are read once at load: a `hon source update` changing the file later in
    /// the session doesn't make `require` fail, in the first state or in a new one.
    #[tokio::test]
    async fn verified_libs_are_read_once_at_load() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("util.lua");
        let original = b"return { word = function() return 'v1' end }".to_vec();
        std::fs::write(&lib, &original).unwrap();
        let libs = LibSource::Verified {
            dir: dir.path().to_path_buf(),
            hashes: std::collections::HashMap::from([(
                "util".to_string(),
                crate::plugins::runtime::sha256_hex(&original),
            )]),
        };
        let server = MockServer::start().await;
        Mock::given(path("/slow"))
            .respond_with(html("x").set_delay(Duration::from_millis(300)))
            .mount(&server)
            .await;
        let fields = r#"
            search = function(query)
                if query == "slow" then http.get(BASE .. "/slow") end
                local w = require("util").word()
                return { { id = w, title = w, url = w } }
            end,
            chapters = function() return {} end,
            pages = function() return {} end,
        "#;
        let source =
            PluginSource::load(&code(&server.uri(), fields), "t.lua", libs, fast_opts()).unwrap();
        std::fs::write(&lib, b"return { word = function() return 'v2' end }").unwrap();

        assert_eq!(source.search("x").await.unwrap()[0].id, "v1");
        // Two at once: the second runs in a newly loaded state.
        let (a, b) = futures::join!(source.search("slow"), source.search("x"));
        assert_eq!(a.unwrap()[0].id, "v1");
        assert_eq!(b.unwrap()[0].id, "v1");

        std::fs::remove_file(&lib).unwrap();
        let (a, b, c) = futures::join!(
            source.search("slow"),
            source.search("slow"),
            source.search("x")
        );
        for r in [a, b, c] {
            assert_eq!(r.unwrap()[0].id, "v1");
        }
    }

    #[tokio::test]
    async fn shared_strings_are_bounded_by_the_text_budget() {
        let source = load(
            "",
            r#"
            search = function(query)
                local s = string.rep("x", 64 * 1024)
                local alts = table.create(1000000, s)
                local out = {}
                for i = 1, 2000 do out[i] = { id = "a", title = "A", url = "u", alt_titles = alts } end
                return out
            end,
            chapters = function()
                local s = string.rep("x", 64 * 1024)
                local out = {}
                for i = 1, 20000 do out[i] = { id = "a", number = i, title = s } end
                return out
            end,
            pages = function() return {} end,
            "#,
        );
        // Generous for slow debug runners; the unbounded copy this guards would take far longer.
        let start = std::time::Instant::now();
        let err = source.search("x").await.unwrap_err().to_string();
        assert_eq!(err, "T: `search` returned more than 64 MiB of text");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        let start = std::time::Instant::now();
        let err = source.chapters(&manga(&source, "m")).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "T: `chapters` returned more than 64 MiB of text"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn alt_titles_are_truncated() {
        let source = load(
            "",
            r#"
            search = function()
                local alts = {}
                for i = 1, 40 do alts[i] = "alt " .. i end
                return { { id = "a", title = "A", url = "u", alt_titles = alts } }
            end,
            chapters = function() return {} end,
            pages = function() return {} end,
            "#,
        );
        let results = source.search("x").await.unwrap();
        assert_eq!(results[0].alt_titles.len(), 32);
        assert_eq!(results[0].alt_titles[31], "alt 32");
    }

    #[tokio::test]
    async fn control_characters_never_reach_the_terminal() {
        let source = load(
            "",
            r#"
            search = function(query)
                if query == "esc" then
                    return { {
                        id = "a", url = "u",
                        title = "\27[31mRed\27[0m \27]52;c;aGk=\7 and\n\tmore",
                        alt_titles = { "\27[2J", "B\r\n" },
                    } }
                elseif query == "id" then
                    return { { id = "a\27b", title = "A", url = "u" } }
                elseif query == "url" then
                    return { { id = "a", title = "A", url = "https://x/\n" } }
                end
                error("bad \27[31m thing\7")
            end,
            chapters = function()
                return { { id = "a", number = 1, title = "\27[1m One \194\155" } }
            end,
            pages = function() return { "https://x/\0" } end,
            "#,
        );
        let results = source.search("esc").await.unwrap();
        assert_eq!(results[0].title, "[31mRed [0m ]52;c;aGk= and more");
        assert_eq!(results[0].alt_titles, ["[2J", "B"]);
        let chapters = source.chapters(&manga(&source, "m")).await.unwrap();
        assert_eq!(chapters[0].title.as_deref(), Some("[1m One"));

        let err = source.search("id").await.unwrap_err().to_string();
        assert_eq!(
            err,
            "T: search result #1: `id` contains a control character"
        );
        let err = source.search("url").await.unwrap_err().to_string();
        assert_eq!(
            err,
            "T: search result #1: `url` contains a control character"
        );
        let err = source.pages(&chapter(&source, "c")).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "T: pages result #1 contains a control character"
        );
        let err = source.search("error").await.unwrap_err().to_string();
        assert!(!err.chars().any(char::is_control), "{err:?}");
        assert!(err.ends_with("bad [31m thing"), "{err:?}");
    }

    #[tokio::test]
    async fn name_is_cleaned_and_errors_stay_one_line() {
        let fields = r#"
            search = function() error("boom") end,
            chapters = function() return {} end,
            pages = function() return {} end,
        "#;
        let evil = code("", fields).replace(r#"name = "T""#, r#"name = "Evil\nName\27[0m""#);
        let source = PluginSource::load(&evil, "t.lua", no_libs(), fast_opts()).unwrap();
        assert_eq!(source.id().name(), "Evil Name [0m");
        assert_eq!(source.manifest().name, "Evil Name [0m");
        let err = source.search("x").await.unwrap_err().to_string();
        assert_eq!(err, "Evil Name [0m: t.lua:5: boom");

        let blank = evil.replace(r#"name = "Evil\nName\27[0m""#, r#"name = "\n\t""#);
        let err = load_err(&blank);
        assert_eq!(err, "t.lua: plugin field `name` must not be empty");
        let lang = code("", fields).replace(r#"lang = "en""#, r#"lang = "en\27""#);
        let err = load_err(&lang);
        assert_eq!(
            err,
            "t.lua: plugin field `lang` contains a control character"
        );
    }

    #[tokio::test]
    async fn long_error_lines_are_cut() {
        let source = load(
            "",
            r#"
            search = function() error(string.rep("é", 5 * 1024 * 1024)) end,
            chapters = function() return {} end,
            pages = function() return {} end,
            "#,
        );
        let err = source.search("x").await.unwrap_err().to_string();
        assert!(err.starts_with("T: t.lua:5: éé"), "{}", &err[..40]);
        assert!(err.len() <= "T: ".len() + 512, "{}", err.len());
    }

    #[tokio::test]
    async fn empty_required_strings_are_refused() {
        let source = load(
            "",
            r#"
            search = function(query)
                if query == "title" then return { { id = "a", title = " \n ", url = "u" } } end
                return { { id = "", title = "A", url = "u" } }
            end,
            chapters = function() return { { id = "", number = 1 } } end,
            pages = function() return { "u", "" } end,
            "#,
        );
        let err = source.search("id").await.unwrap_err().to_string();
        assert_eq!(err, "T: search result #1: `id` must not be empty");
        let err = source.search("title").await.unwrap_err().to_string();
        assert_eq!(err, "T: search result #1: `title` must not be empty");
        let err = source.chapters(&manga(&source, "m")).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "T: chapters result #1: `id` must not be empty"
        );
        let err = source.pages(&chapter(&source, "c")).await.unwrap_err();
        assert_eq!(err.to_string(), "T: pages result #2 must not be empty");
    }

    #[tokio::test]
    async fn newer_api_is_refused_before_other_manifest_errors() {
        let code = r#"return { id = "t", api = 4 }"#;
        let err = load_err(code);
        assert_eq!(
            err,
            "t.lua: needs a newer hon (plugin api 4, this hon supports 3)"
        );
    }

    #[tokio::test]
    async fn id_must_be_a_safe_file_name() {
        let long = "a".repeat(65);
        for bad in [
            "",
            "-x",
            "_x",
            "Bad",
            "a/b",
            "a.b",
            "a b",
            "../x",
            long.as_str(),
        ] {
            let fields = DEFAULT_FUNCTIONS.to_string();
            let code = code("", &fields).replace(r#"id = "t""#, &format!(r#"id = "{bad}""#));
            let err = load_err(&code);
            assert!(
                err.starts_with("t.lua: plugin field `id` must be"),
                "{bad}: {err}"
            );
        }
        let ok = "a".repeat(64);
        for good in ["a", "0", "a-b_c9", ok.as_str()] {
            let code =
                code("", DEFAULT_FUNCTIONS).replace(r#"id = "t""#, &format!(r#"id = "{good}""#));
            let source = PluginSource::load(&code, "t.lua", no_libs(), fast_opts()).unwrap();
            assert_eq!(source.id().slug(), good);
        }
    }

    /// As [`code`], for `api = 2` and with a list `popular`.
    fn browsing(base: &str, browse: &str) -> String {
        let fields = format!(
            r#"lists = {{ {{ id = "popular", name = "Popular" }} }},
            browse = function(list, from) {browse} end, {DEFAULT_FUNCTIONS}"#
        );
        code(base, &fields).replace("api = 1", "api = 2")
    }

    fn load_code(code: &str) -> PluginSource {
        PluginSource::load(code, "t.lua", no_libs(), fast_opts()).unwrap()
    }

    #[tokio::test]
    async fn browse_reads_entries_and_goes_on_from_next() {
        let source = load_code(&browsing(
            "https://example.com",
            r#"
            local page = from or 1
            log.debug(tostring(from))
            return {
                results = {
                    { id = list .. page, title = " Blue\n Harbor ", url = BASE .. "/m",
                      alt_titles = { "Harbor" }, cover = BASE .. "/c.jpg" },
                    { id = "b" .. page, title = "B", url = BASE .. "/b" },
                },
                next = page < 3 and page + 1 or nil,
            }"#,
        ));
        assert_eq!(source.lists().len(), 1);
        assert_eq!(source.lists()[0].name, "Popular");
        let mut listing = crate::browse::Listing::default();
        let mut pages = 0;
        while !listing.done() {
            let page = crate::browse::page(&source, "popular", listing.next()).await;
            assert_eq!(listing.add(page.unwrap()), 2);
            pages += 1;
        }
        assert_eq!(pages, 3);
        let ids: Vec<&str> = listing.entries.iter().map(|e| &*e.manga.id).collect();
        assert_eq!(ids, ["popular1", "b1", "popular2", "b2", "popular3", "b3"]);
        let first = &listing.entries[0];
        assert_eq!(first.manga.title, "Blue Harbor");
        assert_eq!(first.manga.alt_titles, ["Harbor"]);
        assert_eq!(first.manga.source, source.id());
        assert_eq!(first.cover.as_deref(), Some("https://example.com/c.jpg"));
        assert_eq!(listing.entries[1].cover, None);
    }

    #[tokio::test]
    async fn next_is_handed_back_as_it_came() {
        let source = load_code(&browsing(
            "",
            r#"
            if from == nil then return { results = {}, next = "a=/+ b" } end
            if from == "a=/+ b" then return { results = {}, next = 7 } end
            if from == 7 then return { results = {}, next = json.null } end
            error("from is " .. tostring(from), 0)"#,
        ));
        let mut from = None;
        let mut seen = Vec::new();
        loop {
            let page = source.browse("popular", from.as_ref()).await.unwrap();
            let Some(next) = page.next else { break };
            seen.push(next.clone());
            from = Some(next);
        }
        assert_eq!(seen, [Cursor::Text("a=/+ b".into()), Cursor::Number(7)]);
    }

    #[tokio::test]
    async fn the_same_next_again_ends_the_list() {
        let source = load_code(&browsing("", r#"return { results = {}, next = "x" }"#));
        let next = source.browse("popular", None).await.unwrap().next.unwrap();
        let again = source.browse("popular", Some(&next)).await.unwrap();
        assert_eq!(again.next, None);
    }

    #[tokio::test]
    async fn bad_browse_output_is_an_error_naming_what() {
        let long = format!(
            r#"return {{ results = {{}}, next = ("x"):rep({}) }}"#,
            MAX_CURSOR + 1
        );
        for (body, expected) in [
            ("return nil", "`browse` must return a table with `results`"),
            (
                "return {}",
                "`browse` must return a table whose `results` is a list",
            ),
            (
                "return { results = 1 }",
                "`browse` must return a table whose `results` is a list",
            ),
            (
                "return { results = { 1 } }",
                "browse result #1 must be a table",
            ),
            (
                r#"return { results = { { id = "a", url = "u" } } }"#,
                "browse result #1: `title` must be a string",
            ),
            (
                r#"return { results = { { id = "a\0", title = "A", url = "u" } } }"#,
                "browse result #1: `id` contains a control character",
            ),
            (
                "return { results = {}, next = {} }",
                "browse: `next` must be a string or a whole number",
            ),
            (
                "return { results = {}, next = 1.5 }",
                "browse: `next` must be a string or a whole number",
            ),
            (
                "return { results = {}, next = 0/0 }",
                "browse: `next` must be a string or a whole number",
            ),
            (
                "return { results = {}, next = true }",
                "browse: `next` must be a string or a whole number",
            ),
            (
                r#"return { results = {}, next = "" }"#,
                "browse: `next` must not be empty",
            ),
            (&long, "browse: `next` is longer than 4 KiB"),
            (r#"error("no such page", 0)"#, "no such page"),
        ] {
            let source = load_code(&browsing("", body));
            let err = source.browse("popular", None).await.unwrap_err();
            assert_eq!(err.to_string(), format!("T: {expected}"), "{body}");
        }
    }

    #[tokio::test]
    async fn browse_results_past_the_limit_are_dropped() {
        let source = load_code(&browsing(
            "",
            r#"local out = {}
            for i = 1, 501 do out[i] = { id = tostring(i), title = "T", url = "u" } end
            return { results = out, next = 2 }"#,
        ));
        let page = source.browse("popular", None).await.unwrap();
        assert_eq!(page.entries.len(), MAX_BROWSE_RESULTS);
        assert_eq!(page.next, Some(Cursor::Number(2)));
    }

    #[tokio::test]
    async fn an_unusable_cover_is_no_cover() {
        for cover in [
            r#""/covers/1.jpg""#,
            r#""file:///etc/passwd""#,
            r#""data:image/png;base64,AAAA""#,
            r#""""#,
            r#""\255""#,
            "1",
            "{}",
            "json.null",
        ] {
            let source = load_code(&browsing(
                "",
                &format!(
                    r#"return {{ results = {{ {{ id = "a", title = "A", url = "u", cover = {cover} }} }} }}"#
                ),
            ));
            let page = source.browse("popular", None).await.unwrap();
            assert_eq!(page.entries[0].cover, None, "{cover}");
        }
    }

    #[tokio::test]
    async fn browse_stops_at_its_deadline() {
        let opts = LoadOpts {
            deadline: Duration::from_millis(100),
            ..fast_opts()
        };
        let code = browsing("", "while true do end");
        let source = PluginSource::load(&code, "t.lua", no_libs(), opts).unwrap();
        let err = source.browse("popular", None).await.unwrap_err();
        assert!(err.to_string().contains("time limit"), "{err}");
    }

    #[tokio::test]
    async fn only_declared_lists_are_browsed() {
        let source = load_code(&browsing("", "return { results = {} }"));
        let err = source.browse("latest", None).await.unwrap_err();
        assert_eq!(err.to_string(), "T: no list `latest`; it has popular");
        let old = load("", DEFAULT_FUNCTIONS);
        let err = old.browse("popular", None).await.unwrap_err();
        assert_eq!(err.to_string(), "T: the plugin has no lists to browse");
    }

    /// An api 1 plugin may keep anything of its own under the names api 2 gave a meaning.
    #[tokio::test]
    async fn api_1_plugins_ignore_lists_browse_and_settings() {
        let source = load(
            "",
            r#"lists = 5, browse = "mine", settings = { page = 1 },
            search = function(query)
                return { { id = "a", title = query, url = "u" } }
            end,
            chapters = function() return {} end,
            pages = function() return {} end,"#,
        );
        assert!(source.lists().is_empty());
        assert!(source.settings().is_empty());
        assert_eq!(source.search("Q").await.unwrap()[0].title, "Q");
    }

    #[tokio::test]
    async fn bad_lists_stop_the_plugin_loading() {
        let with = |fields: &str| {
            code("", &format!("{fields} {DEFAULT_FUNCTIONS}")).replace("api = 1", "api = 2")
        };
        let f = "browse = function() end,";
        let seventeen: String = (0..17)
            .map(|i| format!(r#"{{ id = "l{i}", name = "L" }},"#))
            .collect();
        for (fields, expected) in [
            (
                r#"lists = { { id = "a", name = "A" } },"#.to_string(),
                "plugin has `lists` but is missing `browse`",
            ),
            (f.to_string(), "plugin has `browse` but is missing `lists`"),
            (
                "lists = {}, browse = 1,".into(),
                "plugin field `browse` must be a function",
            ),
            (
                format!("{f} lists = 1,"),
                "plugin field `lists` must be a list",
            ),
            (
                format!("{f} lists = {{}},"),
                "plugin field `lists` must not be empty",
            ),
            (
                format!(r#"{f} lists = {{ popular = "Popular" }},"#),
                "plugin field `lists` must be a list",
            ),
            (
                format!("{f} lists = {{ 1 }},"),
                "plugin field `lists[1]` must be a table",
            ),
            (
                format!(r#"{f} lists = {{ {{ id = "a" }} }},"#),
                "plugin field `lists[1]` is missing `name`",
            ),
            (
                format!(r#"{f} lists = {{ {{ id = "a", name = "\n" }} }},"#),
                "plugin field `lists[1].name` must not be empty",
            ),
            (
                format!(r#"{f} lists = {{ {{ id = "a", name = ("n"):rep(81) }} }},"#),
                "plugin field `lists[1].name` is longer than 80 characters",
            ),
            (
                format!(
                    r#"{f} lists = {{ {{ id = "a", name = "A" }}, {{ id = "a", name = "B" }} }},"#
                ),
                "plugin field `lists[2].id` repeats the id `a`",
            ),
            (
                format!("{f} lists = {{ {seventeen} }},"),
                "plugin field `lists` has 17 entries; the limit is 16",
            ),
        ] {
            assert_eq!(
                load_err(&with(&fields)),
                format!("t.lua: {expected}"),
                "{fields}"
            );
        }
        let err = load_err(&with(&format!(
            r#"{f} lists = {{ {{ id = "A b", name = "A" }} }},"#
        )));
        assert!(
            err.starts_with("t.lua: plugin field `lists[1].id` must be"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn covers_come_with_the_plugins_headers_and_a_cap() {
        let server = MockServer::start().await;
        Mock::given(path("/c.jpg"))
            .and(header("referer", "https://example.com/"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"cover".to_vec()))
            .mount(&server)
            .await;
        Mock::given(path("/big.jpg"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1; COVER_CAP + 1]))
            .mount(&server)
            .await;
        let source = load(
            "",
            &format!(
                r#"headers = {{ Referer = "https://example.com/" }},
                fetch_page = function() error("not for covers") end, {DEFAULT_FUNCTIONS}"#
            ),
        );
        let url = |p: &str| format!("{}{p}", server.uri());
        assert_eq!(source.fetch_cover(&url("/c.jpg")).await.unwrap(), b"cover");
        let err = source.fetch_cover(&url("/big.jpg")).await.unwrap_err();
        assert!(err.to_string().ends_with("larger than 8 MiB"), "{err}");
        assert!(source.fetch_cover(&url("/gone.jpg")).await.is_err());
    }

    #[tokio::test]
    async fn load_errors_are_one_clean_line() {
        let err = load_err(r#"error("nope")"#);
        assert_eq!(err, "t.lua: t.lua:1: nope");
        let err = load_err("return {");
        assert!(err.starts_with("t.lua: "), "{err}");
        assert!(!err.contains('\n'), "{err}");
    }
}
