//! Novels already on disk: the EPUB files in the library folders. Each file is a volume, and
//! volumes make up a series by what the files say about themselves, wherever they are. The
//! comics in the same folders are [`crate::local`]'s.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};
use std::time::SystemTime;

use anyhow::{Context, anyhow, bail, ensure};
use regex::Regex;

use crate::download::natural;
use crate::epub::{self, Book};
use crate::model::{ChapterNo, ChapterRef, Kind, MangaRef, PageRef, SourceId, normalize_title};
use crate::sources::Source;
use crate::text::ChapterText;

pub const SLUG: &str = "local-novels";

/// How deep files may sit in a library folder: `Library/Author/Series/Volume/Book.epub`.
const MAX_DEPTH: usize = 4;

pub fn id() -> SourceId {
    SourceId::new(SLUG, "Local")
}

/// A book, or why it can't be read.
pub type Opened = Result<Arc<Book>, String>;

#[derive(Clone, Debug)]
pub struct NovelSeries {
    pub title: String,
    /// Ascending, one per number.
    pub volumes: Vec<Volume>,
    /// Chapters hon downloaded, each in a file of its own.
    pub chapters: Vec<Single>,
}

#[derive(Clone, Debug)]
pub struct Single {
    pub number: ChapterNo,
    pub path: PathBuf,
    pub book: Arc<Book>,
}

#[derive(Clone, Debug)]
pub struct Volume {
    /// `None` for a book on its own that has none.
    pub number: Option<ChapterNo>,
    pub path: PathBuf,
    pub book: Opened,
}

impl NovelSeries {
    /// What the series is found by, here and in the database.
    pub fn key(&self) -> String {
        normalize_title(&self.title)
    }

    pub fn manga(&self) -> MangaRef {
        MangaRef {
            source: id(),
            id: self.key(),
            title: self.title.clone(),
            alt_titles: Vec::new(),
            url: self
                .books()
                .next()
                .map(|b| b.path.display().to_string())
                .unwrap_or_default(),
        }
    }

    /// The files that can be read, the first volume's first.
    pub fn books(&self) -> impl Iterator<Item = &Arc<Book>> {
        let volumes = self.volumes.iter().filter_map(|v| v.book.as_ref().ok());
        volumes.chain(self.chapters.iter().map(|c| &c.book))
    }

    /// Ascending, one per number: a volume's when a downloaded chapter has the same one.
    pub fn chapter_refs(&self) -> Vec<ChapterRef> {
        let volumes = self.volumes.iter().flat_map(Volume::chapter_refs);
        let singles = self.chapters.iter().map(Single::chapter_ref);
        let mut chapters: Vec<ChapterRef> = volumes.chain(singles).collect();
        chapters.sort_by_key(|c| c.number);
        chapters.dedup_by_key(|c| c.number);
        chapters
    }
}

/// When the file was last changed.
fn modified(path: &Path) -> Option<jiff::Timestamp> {
    let at = fs::metadata(path).and_then(|m| m.modified()).ok()?;
    jiff::Timestamp::try_from(at).ok()
}

impl Single {
    fn chapter_ref(&self) -> ChapterRef {
        let first = self.book.chapters.first();
        ChapterRef {
            source: id(),
            id: format!("{}:{}", first.map_or(1, |c| c.number), self.path.display()),
            number: self.number,
            title: first.and_then(|c| c.title.clone()),
            published: modified(&self.path),
        }
    }
}

/// What to call a chapter. Its title says it all in a book, where `number` is only its place in
/// the contents; a site's may leave the number out.
pub fn chapter_name(number: ChapterNo, title: Option<&str>, source: &str) -> String {
    let n = number.value().to_string();
    let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) else {
        return format!("Chapter {n}");
    };
    let named = title
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .any(|part| part.trim_matches('.') == n);
    if source == SLUG || number.volume().is_some() || named {
        return title.to_string();
    }
    format!("{n}. {title}")
}

impl Volume {
    /// A volume that can't be read has one chapter, which says why when it's opened.
    fn chapter_refs(&self) -> Vec<ChapterRef> {
        let published = modified(&self.path);
        let chapter = |number: u32, title: Option<String>| {
            let place = ChapterNo::parse(&number.to_string()).expect("a chapter number");
            ChapterRef {
                source: id(),
                id: format!("{number}:{}", self.path.display()),
                number: self.number.map_or(place, |v| place.in_volume(v)),
                title,
                published,
            }
        };
        match &self.book {
            Ok(book) => book
                .chapters
                .iter()
                .map(|c| chapter(c.number, c.title.clone()))
                .collect(),
            Err(_) => vec![chapter(1, Some(file_title(&self.path)))],
        }
    }
}

/// The library folders' novels as a source.
pub struct LocalNovels {
    roots: RwLock<Vec<PathBuf>>,
    books: Arc<Books>,
}

impl LocalNovels {
    pub fn new(roots: Vec<PathBuf>) -> LocalNovels {
        LocalNovels {
            roots: RwLock::new(roots),
            books: Arc::default(),
        }
    }

    pub fn set_roots(&self, roots: Vec<PathBuf>) {
        *self.roots.write().unwrap_or_else(PoisonError::into_inner) = roots;
    }

    /// Every series in the library folders, by title. Files that didn't change since the last
    /// time aren't read again.
    pub async fn series(&self) -> anyhow::Result<Vec<NovelSeries>> {
        let roots = self
            .roots
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let books = self.books.clone();
        Ok(tokio::task::spawn_blocking(move || books.scan(&roots)).await?)
    }

    /// The series the EPUB at `file` is part of: with everything in the library folders when
    /// it's in one, else with the files next to it.
    pub async fn holding(&self, file: &Path) -> anyhow::Result<Option<NovelSeries>> {
        let file = std::path::absolute(file)?;
        let inside = {
            let roots = self.roots.read().unwrap_or_else(PoisonError::into_inner);
            roots.iter().any(|r| file.starts_with(r))
        };
        let all = match inside {
            true => self.series().await?,
            false => {
                let file = file.clone();
                tokio::task::spawn_blocking(move || beside(&file)).await?
            }
        };
        let has = |s: &NovelSeries| {
            let volumes = s.volumes.iter().map(|v| &v.path);
            let mut files = volumes.chain(s.chapters.iter().map(|c| &c.path));
            files.any(|p| *p == file)
        };
        Ok(all.into_iter().find(has))
    }
}

/// The series in the EPUBs of `file`'s folder, not those in the folders inside it.
fn beside(file: &Path) -> Vec<NovelSeries> {
    let folder = file.parent().unwrap_or(Path::new("."));
    let mut files = Vec::new();
    find_files(folder, MAX_DEPTH, &mut files);
    files.sort_by_cached_key(|p| natural(&p.to_string_lossy()));
    let books = Books::default();
    let found = files
        .into_iter()
        .map(|path| Found::new(books.open(&path), path, &[]));
    group(found.collect())
}

#[async_trait::async_trait]
impl Source for LocalNovels {
    fn id(&self) -> SourceId {
        id()
    }

    fn kind(&self) -> Kind {
        Kind::Novel
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<MangaRef>> {
        let query = normalize_title(query);
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut found = self.series().await?;
        found.retain(|s| {
            let title = s.key();
            words.iter().all(|w| title.contains(w))
        });
        Ok(found.iter().map(NovelSeries::manga).collect())
    }

    async fn chapters(&self, manga: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
        let series = self.series().await?;
        if let Some(series) = series.iter().find(|s| s.key() == manga.id) {
            return Ok(series.chapter_refs());
        }
        // One opened from outside the library folders is still where it was.
        let file = Path::new(&manga.url);
        if file.is_file()
            && let Some(series) = self.holding(file).await?
            && series.key() == manga.id
        {
            return Ok(series.chapter_refs());
        }
        bail!("{} isn't in the library folders anymore", manga.title)
    }

    async fn pages(&self, _: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
        bail!("a novel has text, not pages")
    }

    async fn text(&self, chapter: &ChapterRef) -> anyhow::Result<ChapterText> {
        let (number, path) = chapter
            .id
            .split_once(':')
            .context("not a chapter in a file")?;
        let (number, path) = (number.parse()?, PathBuf::from(path));
        let books = self.books.clone();
        tokio::task::spawn_blocking(move || {
            let book = books.open(&path).map_err(|e| anyhow!("{e}"))?;
            book.text(number)
        })
        .await?
    }

    async fn fetch_page(&self, page: &PageRef) -> anyhow::Result<Vec<u8>> {
        ensure!(epub::holds(page), "not an image in an EPUB");
        image(self, page).await
    }
}

/// The EPUB a [`LocalNovels`] chapter is in.
pub fn chapter_file(ch: &ChapterRef) -> Option<PathBuf> {
    Some(chapter_place(ch)?.0)
}

/// The EPUB a [`LocalNovels`] chapter is in, and which one of its chapters it is.
pub fn chapter_place(ch: &ChapterRef) -> Option<(PathBuf, u32)> {
    let (number, path) = ch.id.split_once(':').filter(|_| ch.source.slug() == SLUG)?;
    Some((PathBuf::from(path), number.parse().ok()?))
}

/// The chapter's text: from `file`, the EPUB hon downloaded it as, when there is one that can
/// be read, else from its source. Its images come from [`image`].
pub async fn text(
    source: &dyn Source,
    ch: &ChapterRef,
    file: Option<PathBuf>,
) -> anyhow::Result<ChapterText> {
    if let Some(file) = file {
        let saved = tokio::task::spawn_blocking(move || Book::open(&file)?.text(1)).await?;
        if let Ok(text) = saved {
            return Ok(text);
        }
    }
    source.text(ch).await
}

/// An image in a chapter's text, from the EPUB it's in or from its source.
pub async fn image(source: &dyn Source, page: &PageRef) -> anyhow::Result<Vec<u8>> {
    if !epub::holds(page) {
        return source.fetch_page(page).await;
    }
    let page = page.clone();
    tokio::task::spawn_blocking(move || epub::fetch(&page)).await?
}

/// A file's modification time and length, which tell whether it changed.
type Stamp = (Option<SystemTime>, u64);

/// The books opened so far.
#[derive(Default)]
struct Books(Mutex<HashMap<PathBuf, (Stamp, Opened)>>);

impl Books {
    fn open(&self, path: &Path) -> Opened {
        let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let stamp = (meta.modified().ok(), meta.len());
        let known = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, book)) = known().get(path)
            && *at == stamp
        {
            return book.clone();
        }
        let book = Book::open(path)
            .map(Arc::new)
            .map_err(|e| format!("{}: {e:#}", file_title(path)));
        known().insert(path.to_path_buf(), (stamp, book.clone()));
        book
    }

    fn scan(&self, roots: &[PathBuf]) -> Vec<NovelSeries> {
        let mut files = Vec::new();
        for root in roots {
            find_files(root, 0, &mut files);
        }
        files.sort_by_cached_key(|p| natural(&p.to_string_lossy()));
        // A library folder may hold another one.
        files.dedup();
        let found: Vec<Found> = files
            .into_iter()
            .map(|path| Found::new(self.open(&path), path, roots))
            .collect();
        let kept: HashSet<&PathBuf> = found.iter().map(|f| &f.path).collect();
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|path, _| kept.contains(path));
        group(found)
    }
}

fn find_files(dir: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(Result::ok).map(|e| e.path()) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if depth < MAX_DEPTH {
                find_files(&path, depth + 1, files);
            }
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("epub"))
        {
            files.push(path);
        }
    }
}

/// The file's name without its extension and what's in brackets, usually who made it.
fn file_title(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or(path.as_os_str());
    let stem = stem.to_string_lossy().replace('_', " ");
    let bare = BRACKETS.replace_all(&stem, " ");
    let bare = bare.split_whitespace().collect::<Vec<_>>().join(" ");
    if bare.is_empty() { stem } else { bare }
}

static BRACKETS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*\]|\([^)]*\)|\{[^}]*\}").expect("a valid regex"));
/// `Overlord, Vol. 3 (light novel): The Bloody Valkyrie`, `Overlord v03`.
static VOLUME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(.*?)(?:\s+[-–—])?[\s,:;(\[]*\b(?:(?:volume|vol\.?)\s*|v\.?)(\d+(?:\.\d+)?)\b",
    )
    .expect("a valid regex")
});
static LAST_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*\S)\s+#?(\d+(?:\.\d+)?)$").expect("a valid regex"));
static NOVEL_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*[(\[](?:light\s+)?novel[)\]]\s*$").expect("a valid regex")
});

/// The series' name and the volume in `title`, by one of the patterns above.
fn split(pattern: &Regex, title: &str) -> Option<(String, ChapterNo)> {
    let found = pattern.captures(title)?;
    Some((without_tag(&found[1]), ChapterNo::parse(&found[2])?))
}

fn without_tag(title: &str) -> String {
    NOVEL_TAG.replace(title, "").trim().to_string()
}

/// A file and what it could be a volume of.
struct Found {
    path: PathBuf,
    book: Opened,
    series: String,
    volume: Option<ChapterNo>,
    /// `Overlord` and 3 for a book titled `Overlord 3`: a volume when there are more like it,
    /// else part of the title.
    maybe: Option<(String, ChapterNo)>,
}

impl Found {
    fn new(book: Opened, path: PathBuf, roots: &[PathBuf]) -> Found {
        let file = file_title(&path);
        let details = book.as_ref().ok();
        let title = details
            .and_then(|b| b.title.clone())
            .unwrap_or_else(|| file.clone());
        let in_title = split(&VOLUME, &title);
        let in_file = split(&VOLUME, &file);
        let volume = details
            .and_then(|b| b.volume)
            .or(in_title.as_ref().map(|(_, n)| *n))
            .or(in_file.as_ref().map(|(_, n)| *n));

        let named = details
            .and_then(|b| b.series.as_deref())
            .map(without_tag)
            .filter(|s| !s.is_empty());
        let (series, maybe) = match (named, in_title) {
            (Some(series), _) => (series, None),
            // Only `Volume 3`: the folder says of what.
            (None, Some((series, _))) if series.is_empty() => {
                let folder = path.parent().filter(|p| !roots.iter().any(|r| r == p));
                let folder = folder.and_then(Path::file_name);
                (
                    folder.map_or(title, |f| f.to_string_lossy().into_owned()),
                    None,
                )
            }
            (None, Some((series, _))) => (series, None),
            (None, None) => (without_tag(&title), split(&LAST_NUMBER, &title)),
        };
        Found {
            path,
            book,
            series,
            volume,
            maybe,
        }
    }
}

fn group(found: Vec<Found>) -> Vec<NovelSeries> {
    let (singles, mut found): (Vec<Found>, Vec<Found>) = found
        .into_iter()
        .partition(|f| f.book.as_ref().is_ok_and(|b| b.chapter.is_some()));
    let mut alike: HashMap<String, usize> = HashMap::new();
    for book in &found {
        let name = book.maybe.as_ref().map_or(&book.series, |(name, _)| name);
        *alike.entry(normalize_title(name)).or_default() += 1;
    }
    for book in &mut found {
        if let Some((name, number)) = book.maybe.take()
            && alike[&normalize_title(&name)] > 1
        {
            book.series = name;
            book.volume = book.volume.or(Some(number));
        }
    }

    let mut series: Vec<(String, Vec<Found>)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for book in found {
        let key = normalize_title(&book.series);
        let i = *at.entry(key).or_insert_with(|| {
            series.push((book.series.clone(), Vec::new()));
            series.len() - 1
        });
        series[i].1.push(book);
    }
    let mut series: Vec<NovelSeries> = series
        .into_iter()
        .map(|(title, books)| NovelSeries {
            title,
            volumes: number_volumes(books),
            chapters: Vec::new(),
        })
        .collect();
    for single in singles {
        let Ok(book) = single.book else { continue };
        let Some(number) = book.chapter else { continue };
        let i = *at
            .entry(normalize_title(&single.series))
            .or_insert_with(|| {
                series.push(NovelSeries {
                    title: single.series.clone(),
                    volumes: Vec::new(),
                    chapters: Vec::new(),
                });
                series.len() - 1
            });
        series[i].chapters.push(Single {
            number,
            path: single.path,
            book,
        });
    }
    series.sort_by_cached_key(|s| natural(&s.title));
    series
}

/// Volumes keep their own numbers, so reading marks stay on the right one. Those without, or
/// with one an earlier file has, follow after the last in the order of their file names.
fn number_volumes(books: Vec<Found>) -> Vec<Volume> {
    let alone = books.len() == 1;
    let mut used = HashSet::new();
    let mut volumes: Vec<Volume> = books
        .into_iter()
        .map(|b| Volume {
            number: b.volume.filter(|&n| used.insert(n)),
            path: b.path,
            book: b.book,
        })
        .collect();
    if alone {
        return volumes;
    }
    let mut last = used.iter().max().map_or(0.0, |n| n.value().floor());
    for volume in volumes.iter_mut().filter(|v| v.number.is_none()) {
        last += 1.0;
        volume.number = ChapterNo::parse(&last.to_string());
    }
    volumes.sort_by_key(|v| v.number);
    volumes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epub::test_books::write_volume;

    struct Library {
        dir: tempfile::TempDir,
        source: LocalNovels,
    }

    impl Library {
        fn new() -> Library {
            let dir = tempfile::tempdir().unwrap();
            let source = LocalNovels::new(vec![dir.path().to_path_buf()]);
            Library { dir, source }
        }

        fn add(&self, file: &str, metadata: &str) -> PathBuf {
            let path = self.dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            write_volume(&path, metadata, &[("One", "<p>a</p>"), ("Two", "<p>b</p>")]);
            path
        }

        fn titled(&self, file: &str, title: &str) -> PathBuf {
            self.add(file, &format!("<dc:title>{title}</dc:title>"))
        }

        /// Each series with its volumes' numbers.
        async fn listed(&self) -> Vec<(String, Vec<String>)> {
            let number = |v: &Volume| v.number.map_or("-".to_string(), |n| n.to_string());
            let series = self.source.series().await.unwrap();
            series
                .iter()
                .map(|s| (s.title.clone(), s.volumes.iter().map(number).collect()))
                .collect()
        }
    }

    fn series(title: &str, volumes: &[&str]) -> (String, Vec<String>) {
        let volumes = volumes.iter().map(|v| v.to_string()).collect();
        (title.to_string(), volumes)
    }

    #[tokio::test]
    async fn a_file_is_found_with_its_series() {
        let library = Library::new();
        let inside = library.titled("a/Overlord 1.epub", "Overlord, Vol. 1");
        library.titled("b/Overlord 2.epub", "Overlord, Vol. 2");
        let found = library.source.holding(&inside).await.unwrap().unwrap();
        assert_eq!(found.volumes.len(), 2, "wherever the others are");

        let elsewhere = LocalNovels::new(Vec::new());
        let found = elsewhere.holding(&inside).await.unwrap().unwrap();
        let chapters = elsewhere.chapters(&found.manga()).await.unwrap();
        assert_eq!(chapters, found.chapter_refs(), "it opens again from there");
        assert_eq!(found.volumes.len(), 1, "only its own folder");
        assert_eq!(found.volumes[0].path, inside);
        let gone = library.dir.path().join("a/none.epub");
        assert!(elsewhere.holding(&gone).await.unwrap().is_none());
    }

    #[test]
    fn titles_split_into_series_and_volume() {
        let split = |title: &str| split(&VOLUME, title).map(|(series, n)| format!("{series}|{n}"));
        for (title, wanted) in [
            (
                "Overlord, Vol. 3 (light novel): The Bloody Valkyrie",
                "Overlord|3",
            ),
            (
                "Mushoku Tensei: Jobless Reincarnation (Light Novel) Vol. 5",
                "Mushoku Tensei: Jobless Reincarnation|5",
            ),
            (
                "Re:ZERO -Starting Life in Another World-, Vol. 5",
                "Re:ZERO -Starting Life in Another World-|5",
            ),
            ("The Shield Hero - Volume 03", "The Shield Hero|3"),
            ("Overlord v12.5", "Overlord|12.5"),
            ("Bookworm: Part 2 Volume 4", "Bookworm: Part 2|4"),
            ("Volume 7", "|7"),
        ] {
            assert_eq!(split(title).as_deref(), Some(wanted), "{title}");
        }
        for title in ["86", "Henry V", "Revolver 3", "Vol de nuit", "Overlord 3"] {
            assert_eq!(split(title), None, "{title}");
        }
    }

    #[tokio::test]
    async fn volumes_find_their_series_wherever_they_are() {
        let library = Library::new();
        library.titled("Overlord, Vol. 10.epub", "Overlord, Vol. 10 (light novel)");
        library.titled("new/Overlord 2.epub", "Overlord, Vol. 2 (light novel)");
        library.add(
            "x.EPUB",
            r#"<dc:title>The Undead King</dc:title><meta name="calibre:series" content="OVERLORD"/>
            <meta name="calibre:series_index" content="1.0"/>"#,
        );
        library.titled("Author/Elantris.epub", "Elantris");
        library.titled("Author/Warbreaker.epub", "Warbreaker");
        library.titled("Author/Catch 22.epub", "Catch 22");
        library.titled("Elite/a.epub", "Classroom 1");
        library.titled("Elite/b.epub", "Classroom 2");
        library.titled("Spice/1.epub", "Volume 1");
        library.titled("Spice/2.epub", "Volume 2");
        library.titled(".hidden/h.epub", "Hidden");
        fs::write(library.dir.path().join("comic.cbz"), "x").unwrap();
        assert_eq!(
            library.listed().await,
            [
                series("Catch 22", &["-"]),
                series("Classroom", &["1", "2"]),
                series("Elantris", &["-"]),
                series("Overlord", &["1", "2", "10"]),
                series("Spice", &["1", "2"]),
                series("Warbreaker", &["-"]),
            ]
        );
    }

    #[tokio::test]
    async fn volumes_without_a_number_of_their_own_come_last() {
        let library = Library::new();
        library.titled("Overlord v3.epub", "Overlord");
        library.titled("Overlord side story.epub", "Overlord");
        library.titled("Overlord v1.epub", "Overlord");
        library.titled("Overlord v1 (other).epub", "Overlord");
        let listed = library.source.series().await.unwrap();
        let volumes: Vec<(String, String)> = listed[0]
            .volumes
            .iter()
            .map(|v| {
                let file = v.path.file_stem().unwrap().to_string_lossy().into_owned();
                (v.number.unwrap().to_string(), file)
            })
            .collect();
        assert_eq!(listed.len(), 1);
        let file = |number: &str| &volumes.iter().find(|(n, _)| n == number).unwrap().1;
        assert_eq!(volumes.len(), 4);
        assert_eq!(file("3"), "Overlord v3");
        assert!(file("1").starts_with("Overlord v1"));
        assert_eq!(volumes[2].0, "4");
        assert_eq!(volumes[3].0, "5");
    }

    #[tokio::test]
    async fn the_source_searches_lists_and_reads() {
        let library = Library::new();
        library.titled("a.epub", "Spice and Wolf, Vol. 1");
        library.titled("b.epub", "Spice and Wolf, Vol. 2");
        library.titled("c.epub", "Alone");
        let source = &library.source;
        assert_eq!(source.kind(), Kind::Novel);
        assert_eq!(source.search("").await.unwrap().len(), 2);
        assert!(source.search("dog").await.unwrap().is_empty());
        let found = source.search("WOLF spice").await.unwrap();
        assert_eq!(found[0].title, "Spice and Wolf");
        assert_eq!(found[0].id, "spice and wolf");

        let chapters = source.chapters(&found[0]).await.unwrap();
        let listed: Vec<(String, Option<&str>)> = chapters
            .iter()
            .map(|c| (c.number.to_string(), c.title.as_deref()))
            .collect();
        assert_eq!(
            listed,
            [
                ("1:1".to_string(), Some("One")),
                ("1:2".to_string(), Some("Two")),
                ("2:1".to_string(), Some("One")),
                ("2:2".to_string(), Some("Two")),
            ]
        );
        let text = source.text(&chapters[3]).await.unwrap();
        assert_eq!(text.blocks[0].text(), "b");
        assert!(source.pages(&chapters[3]).await.is_err());

        let alone = source.search("alone").await.unwrap();
        let chapters = source.chapters(&alone[0]).await.unwrap();
        assert_eq!(
            chapters[0].number.to_string(),
            "1",
            "no volume to tell apart"
        );

        source.set_roots(Vec::new());
        assert!(source.search("alone").await.unwrap().is_empty());
        assert_eq!(source.chapters(&alone[0]).await.unwrap(), chapters);
        fs::remove_file(&alone[0].url).unwrap();
        assert!(source.chapters(&alone[0]).await.is_err());
    }

    #[tokio::test]
    async fn downloaded_chapters_fill_in_around_the_volumes() {
        let library = Library::new();
        library.titled("Overlord v1.epub", "Overlord, Vol. 1");
        let single = |file: &str, number: &str| {
            let metadata = format!(
                r#"<dc:title>x</dc:title><meta name="calibre:series" content="Overlord"/>
                <meta name="hon:chapter" content="{number}"/>"#
            );
            library.add(file, &metadata);
        };
        single("Overlord/b.epub", "2:3");
        single("Overlord/a.epub", "1:2");
        assert_eq!(library.listed().await, [series("Overlord", &["1"])]);
        let manga = &library.source.search("overlord").await.unwrap()[0];
        let chapters = library.source.chapters(manga).await.unwrap();
        let numbers: Vec<String> = chapters.iter().map(|c| c.number.to_string()).collect();
        assert_eq!(numbers, ["1:1", "1:2", "2:3"]);
        assert!(chapters[1].id.contains("Overlord v1"), "the volume's own");
        assert!(library.source.text(&chapters[2]).await.is_ok());
    }

    #[test]
    fn a_chapters_name_has_its_number_once() {
        let name = |n: &str, title| chapter_name(ChapterNo::parse_key(n).unwrap(), title, "x");
        assert_eq!(name("7", None), "Chapter 7");
        assert_eq!(name("7", Some("  ")), "Chapter 7");
        assert_eq!(name("7", Some("Tea")), "7. Tea");
        assert_eq!(name("7", Some("Chapter 7: Tea")), "Chapter 7: Tea");
        assert_eq!(name("7", Some("17 again")), "7. 17 again");
        assert_eq!(name("3:7", Some("Tea")), "Tea");
        let local = chapter_name(ChapterNo::parse("7").unwrap(), Some("Tea"), SLUG);
        assert_eq!(local, "Tea");
    }

    #[tokio::test]
    async fn a_damaged_volume_says_so_and_a_replaced_one_is_read_again() {
        let library = Library::new();
        library.titled("Overlord v1.epub", "Overlord, Vol. 1");
        let broken = library.dir.path().join("Overlord v2 [x].epub");
        fs::write(&broken, "half a downl").unwrap();
        assert_eq!(library.listed().await, [series("Overlord", &["1", "2"])]);
        let manga = &library.source.search("overlord").await.unwrap()[0];
        let chapters = library.source.chapters(manga).await.unwrap();
        assert_eq!(chapters.len(), 3);
        assert_eq!(chapters[2].title.as_deref(), Some("Overlord v2"));
        let err = library.source.text(&chapters[2]).await.unwrap_err();
        assert!(
            err.to_string().starts_with("Overlord v2: not an EPUB"),
            "{err}"
        );

        library.titled("Overlord v2 [x].epub", "Overlord, Vol. 2");
        let chapters = library.source.chapters(manga).await.unwrap();
        assert_eq!(chapters.len(), 4);
        assert!(library.source.text(&chapters[2]).await.is_ok());
    }
}
