//! Comics and manga already on disk: library folders, hon's downloads, or any file another
//! app hands over. Each folder in a library folder is a series and each comic file or image
//! folder in it a chapter; a comic file on its own is a one-shot series.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use regex::Regex;

use crate::comicinfo::ComicInfo;
use crate::download::{Chapter, SAVED_PAGES, is_chapter_file, is_image_file, natural};
use crate::model::{ChapterNo, ChapterRef, MangaRef, PageRef, SourceId, normalize_title};
use crate::sources::Source;

pub const SLUG: &str = "local";

/// How deep series may sit in a library folder: `Library/Publisher/Series/Chapter.cbz`.
const MAX_DEPTH: usize = 3;

/// How long to go on opening a series' files for their titles. A thousand take well under a
/// second on a disk in the machine, but maybe not on a slow network share, and chapters
/// without a title beat a source that times out.
const TITLES_WITHIN: Duration = Duration::from_secs(2);

/// Page URLs of local pages start with this, then the page number and the file.
const SCHEME: &str = "local:";

pub fn id() -> SourceId {
    SourceId::new(SLUG, "Local")
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalSeries {
    pub title: String,
    /// The series' folder, or the file of a one-shot.
    pub path: PathBuf,
    /// Ascending, one per number.
    pub chapters: Vec<LocalChapter>,
    /// A `cover`, `folder` or `poster` image in the series' folder.
    pub cover: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalChapter {
    pub number: ChapterNo,
    /// Set when the file's name says more than its number, as volumes and unnumbered files
    /// do; `LocalSeries::read_titles` finds the others.
    pub title: Option<String>,
    pub path: PathBuf,
}

/// The file or folder a Local chapter is read from (its id); `None` for another source's.
pub fn chapter_file(ch: &ChapterRef) -> Option<PathBuf> {
    (ch.source.slug() == SLUG).then(|| PathBuf::from(&ch.id))
}

impl LocalSeries {
    pub fn manga(&self) -> MangaRef {
        MangaRef {
            source: id(),
            id: self.path.to_string_lossy().into_owned(),
            title: self.title.clone(),
            alt_titles: Vec::new(),
            url: self.path.display().to_string(),
        }
    }

    pub fn chapter_refs(&self) -> Vec<ChapterRef> {
        self.chapters
            .iter()
            .map(|c| ChapterRef {
                source: id(),
                id: c.path.to_string_lossy().into_owned(),
                number: c.number,
                title: c.title.clone(),
                published: modified(&c.path),
            })
            .collect()
    }

    /// The database keys the series is found by.
    pub fn keys(&self) -> Vec<String> {
        vec![normalize_title(&self.title)]
    }

    /// Fills in the titles only the files' ComicInfo knows. This opens every file, so
    /// scanning a library doesn't do it.
    pub fn read_titles(&mut self) {
        let start = Instant::now();
        for ch in self.chapters.iter_mut().filter(|c| c.title.is_none()) {
            if start.elapsed() > TITLES_WITHIN {
                return;
            }
            ch.title = ComicInfo::read(&ch.path)
                .and_then(|info| info.title)
                .filter(|title| !only_numbers(title, ch.number));
        }
    }
}

/// Whether a title is no more than `Chapter 12`, which many tools write for untitled ones.
fn only_numbers(title: &str, number: ChapterNo) -> bool {
    let rest = title.trim_start_matches(|c: char| !c.is_ascii_digit());
    let label = normalize_title(&title[..title.len() - rest.len()]);
    ["", "chapter", "ch", "episode", "ep"].contains(&label.as_str())
        && ChapterNo::parse(rest) == Some(number)
}

fn modified(path: &Path) -> Option<jiff::Timestamp> {
    let time = fs::metadata(path).ok()?.modified().ok()?;
    jiff::Timestamp::try_from(time).ok()
}

/// Every series in `roots`, by title. Folders that can't be read are skipped.
pub fn scan(roots: &[PathBuf]) -> Vec<LocalSeries> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        if seen.insert(root.clone()) {
            scan_folder(root, 0, &mut found);
        }
    }
    found.sort_by_key(|s| natural(&s.title));
    found
}

fn scan_folder(dir: &Path, depth: usize, found: &mut Vec<LocalSeries>) {
    for entry in entries(dir) {
        if entry.is_dir() {
            match series_at(&entry) {
                Some(series) => found.push(series),
                None if depth + 1 < MAX_DEPTH => scan_folder(&entry, depth + 1, found),
                None => {}
            }
        } else if is_chapter_file(&entry) {
            found.extend(series_at(&entry));
        }
    }
}

/// The visible entries of a folder; none when it can't be read.
fn entries(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    read.filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| !is_hidden_or_partial(p))
        .collect()
}

/// Dotfiles, unfinished downloads and the reader's saved pages aren't chapters.
fn is_hidden_or_partial(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.starts_with('.') || name.ends_with(".part") || name == SAVED_PAGES
}

/// The series at `path`: a folder of chapters, a folder of images (a one-shot), or a comic
/// file (a one-shot). `None` when there's nothing to read there.
pub fn series_at(path: &Path) -> Option<LocalSeries> {
    let title = title_of(path);
    if !path.is_dir() {
        if !path.is_file() || !is_chapter_file(path) {
            return None;
        }
        return Some(LocalSeries {
            chapters: vec![LocalChapter {
                number: ChapterNo::parse("1").expect("a chapter number"),
                title: None,
                path: path.to_path_buf(),
            }],
            title: spelled_out(title, path),
            path: path.to_path_buf(),
            cover: None,
        });
    }
    let mut files = Vec::new();
    let mut cover = None;
    let mut pages = false;
    for entry in entries(path) {
        if entry.is_dir() {
            if has_images(&entry) {
                files.push(entry);
            }
        } else if is_chapter_file(&entry) {
            files.push(entry);
        } else if is_image_file(&entry) {
            if is_cover(&entry) {
                cover.get_or_insert(entry);
            } else {
                pages = true;
            }
        }
    }
    if files.is_empty() && !pages {
        return None;
    }
    if files.is_empty() {
        files.push(path.to_path_buf());
    }
    let chapters = number_chapters(&title, files);
    Some(LocalSeries {
        title: spelled_out(title, &chapters[0].path),
        chapters,
        path: path.to_path_buf(),
        cover,
    })
}

fn title_of(path: &Path) -> String {
    let name = if path.is_dir() {
        path.file_name()
    } else {
        path.file_stem()
    };
    name.unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// `title` as ComicInfo in the series' file `chapter` has it, when `title` looks to have lost
/// characters a file name can't hold (`Re_Zero` for `Re:Zero`). Reading progress is kept under
/// the normalized title, so a series ComicInfo files under any other keeps its own.
fn spelled_out(title: String, chapter: &Path) -> String {
    if !title.contains('_') {
        return title;
    }
    ComicInfo::read(chapter)
        .and_then(|info| info.series)
        .filter(|series| normalize_title(series) == normalize_title(&title))
        .unwrap_or(title)
}

fn has_images(dir: &Path) -> bool {
    entries(dir).iter().any(|p| p.is_file() && is_image_file(p))
}

fn is_cover(path: &Path) -> bool {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    ["cover", "folder", "poster"].contains(&stem.to_lowercase().as_str())
}

/// Numbers chapters by their names, and by ComicInfo the ones whose name has no number or
/// the same one as another's. When that leaves a file without a number of its own, all go by
/// their order instead, so every file still gets a chapter.
///
/// Reading progress is kept by number, so a name that works is never overruled: files that
/// were numbered by name before hon read ComicInfo keep their numbers.
fn number_chapters(series: &str, mut files: Vec<PathBuf>) -> Vec<LocalChapter> {
    files.sort_by_key(|p| natural(&p.file_name().unwrap_or_default().to_string_lossy()));
    let mut chapters = numbered(series, &files).unwrap_or_else(|| {
        files
            .into_iter()
            .enumerate()
            .map(|(i, path)| LocalChapter {
                number: ChapterNo::parse(&(i + 1).to_string()).expect("a chapter number"),
                title: Some(title_of(&path)),
                path,
            })
            .collect()
    });
    chapters.sort_by_key(|c| c.number);
    chapters
}

/// The chapters by the numbers in their names and ComicInfo; `None` as soon as one has none
/// of its own, so a library without ComicInfo has at most one file per series opened.
fn numbered(series: &str, files: &[PathBuf]) -> Option<Vec<LocalChapter>> {
    let named: Vec<Option<(ChapterNo, Option<String>)>> = files
        .iter()
        .map(|p| parse_name(series, &title_of(p)))
        .collect();
    let mut uses: HashMap<ChapterNo, usize> = HashMap::new();
    for (number, _) in named.iter().flatten() {
        *uses.entry(*number).or_default() += 1;
    }
    let mut taken = HashSet::new();
    files
        .iter()
        .zip(named)
        .map(|(path, named)| {
            let (number, title) = match named {
                Some((number, title)) if uses[&number] == 1 => (number, title),
                _ => {
                    let info = ComicInfo::read(path)?;
                    let number = info.number?;
                    let title = info.title.filter(|t| !only_numbers(t, number));
                    (number, Some(title.unwrap_or_else(|| title_of(path))))
                }
            };
            taken.insert(number).then(|| LocalChapter {
                number,
                title,
                path: path.clone(),
            })
        })
        .collect()
}

static BRACKETS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*\]|\([^)]*\)|\{[^}]*\}").expect("a valid regex"));
static CHAPTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z])(?:chapter|chap|ch|c|episode|ep|#)\.?\s*(\d+(?:\.\d+)?)")
        .expect("a valid regex")
});
static VOLUME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z])(?:volume|vol|v)\.?\s*(\d+(?:\.\d+)?)").expect("a valid regex")
});
static NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d+(?:\.\d+)?").expect("a valid regex"));

/// A chapter's number from its file name (`Title - Ch 12`, `c012`, `#12.5`, `Vol 3`, `012`),
/// and a title when it's a volume.
fn parse_name(series: &str, name: &str) -> Option<(ChapterNo, Option<String>)> {
    let name = BRACKETS.replace_all(name, " ");
    let rest = after_title(&name, series);
    let number = |m: regex::Match| ChapterNo::parse(m.as_str());
    if let Some(c) = CHAPTER.captures(rest) {
        return Some((number(c.get(1)?)?, None));
    }
    if let Some(v) = VOLUME.captures(rest) {
        let n = number(v.get(1)?)?;
        return Some((n, Some(format!("Volume {n}"))));
    }
    Some((number(NUMBER.find(rest)?)?, None))
}

/// `name` after the series' title, compared by letters and digits only, so `Re_Zero - 3`
/// loses `Re:Zero`; all of `name` when it doesn't start with the title.
fn after_title<'a>(name: &'a str, series: &str) -> &'a str {
    let mut wanted = series
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .peekable();
    if wanted.peek().is_none() {
        return name;
    }
    for (i, c) in name.char_indices() {
        if !c.is_alphanumeric() {
            continue;
        }
        for lower in c.to_lowercase() {
            if wanted.next() != Some(lower) {
                return name;
            }
        }
        if wanted.peek().is_none() {
            return &name[i + c.len_utf8()..];
        }
    }
    name
}

/// The series a file or folder someone opened belongs to, and which of its chapters it is.
/// A folder of chapters is that series, with no chapter picked. A chapter is read along
/// with the others next to it, unless it sits loose in one of `roots`, where it's a one-shot.
pub fn locate(path: &Path, roots: &[PathBuf]) -> Option<(LocalSeries, Option<usize>)> {
    let path = std::path::absolute(path).ok()?;
    if path.is_dir()
        && let Some(series) = series_at(&path)
        && series.chapters.iter().all(|c| c.path != path)
    {
        return Some((series, None));
    }
    let parent = path.parent();
    let loose = parent.is_some_and(|p| roots.iter().any(|r| same_dir(r, p)));
    if !loose
        && let Some(series) = parent.and_then(series_at)
        && let Some(i) = series.chapters.iter().position(|c| c.path == path)
    {
        return Some((series, Some(i)));
    }
    let series = series_at(&path)?;
    Some((series, Some(0)))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Chapter files open for reading, a page at a time. The few read last stay open, so a
/// strip running on from one chapter into the next doesn't open each again for every page.
#[derive(Default)]
pub struct ChapterFiles {
    /// The one read last comes last.
    open: Mutex<Vec<(PathBuf, Arc<Mutex<Chapter>>)>>,
}

/// How many chapter files stay open: the one being read and the ones before and after it.
const KEPT_OPEN: usize = 3;

impl ChapterFiles {
    async fn chapter(&self, path: &Path) -> anyhow::Result<Arc<Mutex<Chapter>>> {
        let found = |open: &mut Vec<(PathBuf, Arc<Mutex<Chapter>>)>| {
            let at = open.iter().position(|(p, _)| p == path)?;
            let entry = open.remove(at);
            let chapter = entry.1.clone();
            open.push(entry);
            Some(chapter)
        };
        if let Some(chapter) = found(&mut lock(&self.open)) {
            return Ok(chapter);
        }
        let file = path.to_path_buf();
        let chapter = tokio::task::spawn_blocking(move || Chapter::open(&file)).await??;
        let chapter = Arc::new(Mutex::new(chapter));
        let mut open = lock(&self.open);
        // Another page of it may have opened it meanwhile.
        if let Some(chapter) = found(&mut open) {
            return Ok(chapter);
        }
        if open.len() >= KEPT_OPEN {
            open.remove(0);
        }
        open.push((path.to_path_buf(), chapter.clone()));
        Ok(chapter)
    }

    /// The pages of the chapter file at `path`.
    pub async fn pages(&self, path: &Path) -> anyhow::Result<Vec<PageRef>> {
        let pages = lock(&*self.chapter(path).await?).len();
        Ok((0..pages)
            .map(|i| PageRef {
                url: format!("{SCHEME}{i}:{}", path.display()),
            })
            .collect())
    }

    pub async fn fetch(&self, page: &PageRef) -> anyhow::Result<Vec<u8>> {
        let rest = page
            .url
            .strip_prefix(SCHEME)
            .context("not a page of a file")?;
        let (index, path) = rest.split_once(':').context("a malformed page")?;
        let index: usize = index.parse()?;
        let chapter = self.chapter(Path::new(path)).await?;
        tokio::task::spawn_blocking(move || lock(&chapter).page(index))
            .await?
            .with_context(|| format!("page {}", index + 1))
    }
}

/// Whether a page is read from a file on this machine, so asking for it again is cheap.
pub fn on_disk(page: &PageRef) -> bool {
    page.url.starts_with(SCHEME)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// The library folders as a source, so search, series pages and the reader treat local
/// series like any other.
pub struct LocalSource {
    roots: RwLock<Vec<PathBuf>>,
    files: ChapterFiles,
}

impl LocalSource {
    pub fn new(roots: Vec<PathBuf>) -> LocalSource {
        LocalSource {
            roots: RwLock::new(roots),
            files: ChapterFiles::default(),
        }
    }

    pub fn roots(&self) -> Vec<PathBuf> {
        self.roots.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn set_roots(&self, roots: Vec<PathBuf>) {
        *self.roots.write().unwrap_or_else(|p| p.into_inner()) = roots;
    }
}

#[async_trait::async_trait]
impl Source for LocalSource {
    fn id(&self) -> SourceId {
        id()
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<MangaRef>> {
        let roots = self.roots();
        let words: Vec<String> = normalize_title(query)
            .split(' ')
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect();
        let all = tokio::task::spawn_blocking(move || scan(&roots)).await?;
        Ok(all
            .iter()
            .filter(|s| {
                let title = normalize_title(&s.title);
                words.iter().all(|w| title.contains(w.as_str()))
            })
            .map(LocalSeries::manga)
            .collect())
    }

    async fn chapters(&self, manga: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
        let path = PathBuf::from(&manga.id);
        let series = tokio::task::spawn_blocking(move || {
            let mut series = series_at(&path)?;
            series.read_titles();
            Some(series)
        })
        .await?;
        let series = series.ok_or_else(|| anyhow!("{} has nothing to read anymore", manga.id))?;
        Ok(series.chapter_refs())
    }

    async fn pages(&self, chapter: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
        self.files.pages(Path::new(&chapter.id)).await
    }

    async fn fetch_page(&self, page: &PageRef) -> anyhow::Result<Vec<u8>> {
        self.files.fetch(page).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comicinfo::NOTHING;
    use crate::download::{Format, chapter_path, test_images, write_chapter};

    fn no(n: &str) -> ChapterNo {
        ChapterNo::parse(n).unwrap()
    }

    fn named(series: &str, name: &str) -> Option<(String, Option<String>)> {
        parse_name(series, name).map(|(n, t)| (n.to_string(), t))
    }

    #[test]
    fn numbers_come_from_the_usual_names() {
        let n = |name: &str| named("Kaiju No. 8", name).map(|(n, _)| n);
        assert_eq!(n("Kaiju No. 8 - Ch 12").as_deref(), Some("12"));
        assert_eq!(n("Kaiju No. 8 - 012").as_deref(), Some("12"));
        assert_eq!(n("Kaiju No_ 8 - Chapter 10.5").as_deref(), Some("10.5"));
        assert_eq!(n("v01 c003 [Group] (2020)").as_deref(), Some("3"));
        assert_eq!(n("#7").as_deref(), Some("7"));
        assert_eq!(n("Episode 4 - 2 Kings").as_deref(), Some("4"));
        assert_eq!(n("Kaiju No. 8"), None, "the title's 8 isn't a chapter");
        assert_eq!(n("Arc of the Moon"), None);
        assert_eq!(
            named("Berserk", "Berserk Vol. 3"),
            Some(("3".into(), Some("Volume 3".into())))
        );
    }

    #[test]
    fn the_title_is_skipped_however_it_was_made_file_safe() {
        assert_eq!(after_title("Re_Zero - 3", "Re:Zero"), " - 3");
        assert_eq!(after_title("Other 3", "Re:Zero"), "Other 3");
        assert_eq!(after_title("3", ""), "3");
    }

    fn touch_cbz(path: &Path) {
        write_chapter(&[test_images::jpeg_rgb()], Format::Cbz, path, &NOTHING).unwrap();
    }

    #[test]
    fn a_library_folder_holds_series_and_one_shots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let series = root.join("Berserk");
        fs::create_dir(&series).unwrap();
        touch_cbz(&series.join("Berserk c002.cbz"));
        touch_cbz(&series.join("Berserk c001.cbz"));
        fs::write(series.join("cover.jpg"), test_images::jpeg_rgb()).unwrap();
        fs::write(series.join("notes.txt"), "x").unwrap();
        touch_cbz(&root.join("Oneshot.cbz"));
        let nested = root.join("Publisher").join("Deep");
        fs::create_dir_all(&nested).unwrap();
        touch_cbz(&nested.join("1.cbz"));
        fs::create_dir(root.join("Empty")).unwrap();
        fs::create_dir(root.join(".hidden")).unwrap();
        touch_cbz(&root.join(".hidden").join("1.cbz"));

        let found = scan(std::slice::from_ref(&root));
        let titles: Vec<&str> = found.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Berserk", "Deep", "Oneshot"]);
        let berserk = &found[0];
        assert_eq!(berserk.cover, Some(series.join("cover.jpg")));
        let numbers: Vec<String> = berserk
            .chapters
            .iter()
            .map(|c| c.number.to_string())
            .collect();
        assert_eq!(numbers, ["1", "2"]);
        assert_eq!(found[2].path, root.join("Oneshot.cbz"));
        assert_eq!(found[2].chapters.len(), 1);
    }

    #[test]
    fn unnumbered_or_clashing_names_go_by_order() {
        let dir = tempfile::tempdir().unwrap();
        let series = dir.path().join("Mix");
        fs::create_dir(&series).unwrap();
        for name in ["Prologue.cbz", "Part 2.cbz", "Part 10.cbz"] {
            touch_cbz(&series.join(name));
        }
        let found = series_at(&series).unwrap();
        let listed: Vec<(String, Option<String>)> = found
            .chapters
            .iter()
            .map(|c| (c.number.to_string(), c.title.clone()))
            .collect();
        assert_eq!(
            listed,
            [
                ("1".into(), Some("Part 2".into())),
                ("2".into(), Some("Part 10".into())),
                ("3".into(), Some("Prologue".into())),
            ]
        );
    }

    /// A cbz with `xml` as its ComicInfo.xml, or none.
    fn cbz_with(path: &Path, xml: Option<&str>) {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("001.png", options).unwrap();
        zip.write_all(&test_images::png()).unwrap();
        if let Some(xml) = xml {
            zip.start_file("ComicInfo.xml", options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    fn numbered(number: &str) -> String {
        format!("<ComicInfo><Number>{number}</Number></ComicInfo>")
    }

    /// The chapters of a series folder `title` holding `files`, each with its ComicInfo.xml.
    fn chapters_of(title: &str, files: &[(&str, Option<String>)]) -> Vec<(String, String)> {
        let dir = tempfile::tempdir().unwrap();
        let series = dir.path().join(title);
        fs::create_dir(&series).unwrap();
        for (name, xml) in files {
            cbz_with(&series.join(name), xml.as_deref());
        }
        let found = series_at(&series).unwrap();
        let name = |c: &LocalChapter| c.path.file_name().unwrap().to_string_lossy().into_owned();
        (found.chapters.iter())
            .map(|c| (c.number.to_string(), name(c)))
            .collect()
    }

    fn listed(chapters: &[(&str, &str)]) -> Vec<(String, String)> {
        (chapters.iter())
            .map(|(n, name)| (n.to_string(), name.to_string()))
            .collect()
    }

    #[test]
    fn a_number_in_the_name_beats_comicinfos() {
        let found = chapters_of(
            "A",
            &[
                ("A c001.cbz", Some(numbered("7"))),
                ("A c002.cbz", Some(numbered("8.5"))),
            ],
        );
        assert_eq!(found, listed(&[("1", "A c001.cbz"), ("2", "A c002.cbz")]));
    }

    #[test]
    fn comicinfo_numbers_the_files_whose_names_dont() {
        let found = chapters_of(
            "A",
            &[
                ("Ch 1.cbz", Some(numbered("99"))),
                ("Extra.cbz", Some(numbered("1.5"))),
                ("Prologue.cbz", Some(numbered("0"))),
                ("v1 #3.cbz", Some(numbered("3"))),
                ("v2 #3.cbz", Some(numbered("13"))),
            ],
        );
        let want = listed(&[
            ("0", "Prologue.cbz"),
            ("1", "Ch 1.cbz"),
            ("1.5", "Extra.cbz"),
            ("3", "v1 #3.cbz"),
            ("13", "v2 #3.cbz"),
        ]);
        assert_eq!(found, want);
    }

    #[test]
    fn without_a_number_for_every_file_they_go_by_order_as_before() {
        let by_order = listed(&[("1", "Extra.cbz"), ("2", "Finale.cbz")]);
        let huge = format!("{}{}", numbered("9"), " ".repeat(2 << 20));
        for bad in [
            None,
            Some("<ComicInfo><Number>9</Numb".to_string()),
            Some(huge),
            Some(numbered("nine")),
            // The same number twice.
            Some(numbered("5")),
        ] {
            let files = [("Extra.cbz", Some(numbered("5"))), ("Finale.cbz", bad)];
            assert_eq!(chapters_of("A", &files), by_order, "{:?}", files[1].1);
        }
    }

    #[tokio::test]
    async fn chapters_take_their_titles_from_comicinfo() {
        let dir = tempfile::tempdir().unwrap();
        let series = dir.path().join("A");
        fs::create_dir(&series).unwrap();
        let titled = |t: &str| Some(format!("<ComicInfo><Title>{t}</Title></ComicInfo>"));
        for (name, xml) in [
            ("Ch 1.cbz", titled("The Fall")),
            ("Ch 2.cbz", titled("Chapter 2")),
            ("Ch 3.cbz", None),
            ("Ch 4.cbz", Some("<oops".into())),
            ("Vol 5.cbz", titled("The Rise")),
            ("Ch 10.5.cbz", titled("Ch. 10.5")),
        ] {
            cbz_with(&series.join(name), xml.as_deref());
        }
        let source = LocalSource::new(vec![dir.path().to_path_buf()]);
        let manga = source.search("a").await.unwrap().remove(0);
        let chapters = source.chapters(&manga).await.unwrap();
        let titles: Vec<Option<&str>> = chapters.iter().map(|c| c.title.as_deref()).collect();
        assert_eq!(
            titles,
            [Some("The Fall"), None, None, None, Some("Volume 5"), None]
        );
    }

    #[test]
    fn an_unnumbered_file_shows_comicinfos_title_or_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let series = dir.path().join("A");
        fs::create_dir(&series).unwrap();
        let xml = "<ComicInfo><Title>Before It All</Title><Number>0</Number></ComicInfo>";
        cbz_with(&series.join("Prologue.cbz"), Some(xml));
        let xml = "<ComicInfo><Title>Chapter 1.5</Title><Number>1.5</Number></ComicInfo>";
        cbz_with(&series.join("Extra.cbz"), Some(xml));
        let found = series_at(&series).unwrap();
        let titles: Vec<Option<&str>> = found.chapters.iter().map(|c| c.title.as_deref()).collect();
        assert_eq!(titles, [Some("Before It All"), Some("Extra")]);
    }

    /// Progress is kept under the title, so only one that's found under the same key will do.
    #[test]
    fn comicinfo_spells_a_file_safe_title_out_but_never_changes_it() {
        let dir = tempfile::tempdir().unwrap();
        let of = |folder: &str, series: &str| {
            let path = dir.path().join(folder);
            fs::create_dir_all(&path).unwrap();
            let xml = format!("<ComicInfo><Series>{series}</Series></ComicInfo>");
            cbz_with(&path.join("Ch 1.cbz"), Some(&xml));
            let found = series_at(&path).unwrap();
            assert_eq!(found.keys(), [normalize_title(folder)]);
            found.title
        };
        assert_eq!(of("Re_Zero", "Re:Zero"), "Re:Zero");
        assert_eq!(of("What If_", "What If...?"), "What If...?");
        assert_eq!(of("My_Folder", "Berserk"), "My_Folder");
        assert_eq!(of("Berserk Digital", "Berserk"), "Berserk Digital");

        let loose = dir.path().join("Fate_Zero.cbz");
        cbz_with(
            &loose,
            Some("<ComicInfo><Series>Fate/Zero</Series><Number>4</Number></ComicInfo>"),
        );
        let one_shot = series_at(&loose).unwrap();
        assert_eq!(one_shot.title, "Fate/Zero");
        assert_eq!(one_shot.chapters[0].number, no("1"));
    }

    #[test]
    fn a_folder_of_images_is_a_chapter_and_hons_downloads_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = chapter_path(dir.path(), "Solo Leveling", no("3"), Format::Images);
        write_chapter(&[test_images::png()], Format::Images, &path, &NOTHING).unwrap();
        touch_cbz(&chapter_path(
            dir.path(),
            "Solo Leveling",
            no("4.5"),
            Format::Cbz,
        ));
        let found = scan(&[dir.path().to_path_buf()]);
        assert_eq!(found.len(), 1);
        let numbers: Vec<String> = found[0]
            .chapters
            .iter()
            .map(|c| c.number.to_string())
            .collect();
        assert_eq!(numbers, ["3", "4.5"]);
        assert!(found[0].chapters.iter().all(|c| c.title.is_none()));

        let saved = dir
            .path()
            .join("Solo Leveling")
            .join(crate::download::SAVED_PAGES);
        fs::create_dir(&saved).unwrap();
        fs::write(saved.join("Chapter 3 page 1.png"), test_images::png()).unwrap();
        assert_eq!(
            scan(&[dir.path().to_path_buf()]),
            found,
            "saved pages aren't a chapter"
        );

        let loose = dir.path().join("Loose");
        fs::create_dir(&loose).unwrap();
        fs::write(loose.join("001.png"), test_images::png()).unwrap();
        let one_shot = series_at(&loose).unwrap();
        assert_eq!(one_shot.chapters[0].path, loose);
    }

    #[test]
    fn an_opened_file_reads_with_its_neighbours_unless_loose_in_a_library() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let series = root.join("Series");
        fs::create_dir(&series).unwrap();
        for n in ["1", "2", "3"] {
            touch_cbz(&series.join(format!("Ch {n}.cbz")));
        }
        let (found, at) = locate(&series.join("Ch 2.cbz"), &[]).unwrap();
        assert_eq!((found.title.as_str(), at), ("Series", Some(1)));
        let (found, at) = locate(&series, &[]).unwrap();
        assert_eq!((found.chapters.len(), at), (3, None));

        touch_cbz(&root.join("Loose.cbz"));
        let (found, at) = locate(&root.join("Loose.cbz"), std::slice::from_ref(&root)).unwrap();
        assert_eq!((found.title.as_str(), at), ("Loose", Some(0)));
        let (found, _) = locate(&root.join("Loose.cbz"), &[]).unwrap();
        assert_eq!(
            found.title,
            dir.path().file_name().unwrap().to_string_lossy()
        );
        assert!(locate(&root.join("missing.cbz"), &[]).is_none());
    }

    #[tokio::test]
    async fn the_source_searches_folder_names_and_reads_pages() {
        let dir = tempfile::tempdir().unwrap();
        let series = dir.path().join("Solo Leveling");
        fs::create_dir(&series).unwrap();
        let pages = vec![test_images::jpeg_rgb(), test_images::png()];
        write_chapter(&pages, Format::Cbz, &series.join("Ch 1.cbz"), &NOTHING).unwrap();
        let source = LocalSource::new(vec![dir.path().to_path_buf()]);

        let found = source.search("solo").await.unwrap();
        assert_eq!(found.len(), 1);
        assert!(source.search("ragnarok").await.unwrap().is_empty());
        let chapters = source.chapters(&found[0]).await.unwrap();
        assert_eq!(chapters.len(), 1);
        assert!(chapters[0].published.is_some());
        let refs = source.pages(&chapters[0]).await.unwrap();
        assert_eq!(refs.len(), 2);
        assert_eq!(source.fetch_page(&refs[1]).await.unwrap(), pages[1]);

        source.set_roots(Vec::new());
        assert!(source.search("solo").await.unwrap().is_empty());
    }
}
