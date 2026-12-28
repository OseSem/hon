//! What AniList knows about a series, kept on disk so each is asked for once: cover and
//! banner art, a dominant color, and the facts a series page shows. Of these a source gives
//! at most a cover, which stands in where AniList has none. Also AniList's trending manga and
//! novels, for the Discover screen.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::cover_key;
use crate::on_disk::OnDisk;
use crate::theme::Color;
use crate::ui::Picture;
use anyhow::Context;
use hon_core::local::LocalSeries;
use hon_core::model::{Kind, normalize_title};
use hon_core::search::TitleGroup;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

const ANILIST: &str = hon_core::suggest::ANILIST;
/// AniList allows 90 requests a minute; a library page asks for a few dozen at most.
const AT_ONCE: usize = 3;
/// Bumped when what's cached changes shape, so older entries are fetched again.
const VERSION: u64 = 3;
/// The version before, whose art files had no image extension: renamed, not fetched again.
const UNNAMED: u64 = 2;
/// The extensions art is kept under. A file is decoded as what its name says it is.
const EXTENSIONS: [&str; 4] = ["jpg", "png", "webp", "gif"];
/// The widest a cover is drawn, on a screen with two pixels to the point.
const COVER_SIZE: (u32, u32) = (480, 720);
const TRENDING_FOR: i64 = 12 * 3600;

const FIELDS: &str = "fragment m on Media { id title { english romaji } description(asHtml: false) \
                      genres averageScore status startDate { year } bannerImage \
                      coverImage { extraLarge color } }";
const BY_ID: &str = "query ($id: Int) { Media(id: $id, type: MANGA) { ...m \
                     staff(sort: RELEVANCE, perPage: 6) { edges { role node { name { full } } } } } }";
/// AniList keeps novels among the manga, by their format.
const MANGA_BY_TITLE: &str = "query ($q: String) { Media(search: $q, type: MANGA, isAdult: false, \
                              format_not_in: [NOVEL], sort: SEARCH_MATCH) { ...m } }";
const NOVEL_BY_TITLE: &str = "query ($q: String) { Media(search: $q, type: MANGA, isAdult: false, \
                              format_in: [NOVEL], sort: SEARCH_MATCH) { ...m \
                              staff(sort: RELEVANCE, perPage: 6) { edges { role node { name { full } } } } } }";
const TRENDING: &str = "query { Page(perPage: 24) { media(type: MANGA, sort: TRENDING_DESC, \
                        isAdult: false, format_in: [MANGA], countryOfOrigin: \"JP\") { ...m } } }";
const TRENDING_NOVELS: &str = "query { Page(perPage: 24) { media(type: MANGA, sort: TRENDING_DESC, \
                               isAdult: false, format_in: [NOVEL]) { ...m } } }";

/// The facts about a series.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    pub description: Option<String>,
    pub genres: Vec<String>,
    /// Out of 100.
    pub score: Option<u32>,
    pub status: Option<String>,
    pub year: Option<i32>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub illustrator: Option<String>,
    color: Option<String>,
    banner_url: Option<String>,
}

/// AniList's entry for a title, and every name it knows the series by.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Names {
    pub anilist_id: Option<i64>,
    /// Titles and synonyms, normalized as search keys are.
    pub names: Vec<String>,
}

const NAMES: &str = "fragment m on Media { id title { english romaji native } synonyms }";

/// A series' art. The handles name files, which are read when they're drawn: a library's
/// covers aren't in memory, only the ones on screen are.
#[derive(Debug, Clone, Default)]
pub struct Cover {
    pub image: Option<Picture>,
    /// Wide key art, when AniList has it and the series' header asked for it.
    pub banner: Option<Picture>,
    /// The cover shrunk and blurred, to stretch behind a header that has no banner.
    pub backdrop: Option<Picture>,
    pub color: Option<Color>,
    pub info: Info,
    /// The art is the series folder's own cover file, which AniList's never replaces.
    pub own: bool,
    /// AniList wasn't asked or didn't answer, so what it has may still replace this.
    pub unanswered: bool,
    /// The file `image` names.
    pub file: Option<PathBuf>,
}

impl Cover {
    /// The cover's file, while the art behind the series' header is still to be asked for.
    pub fn wants_header(&self) -> Option<PathBuf> {
        let wanted = self.banner.is_none() && self.backdrop.is_none();
        self.file.clone().filter(|_| wanted)
    }

    fn stand_in(&mut self, file: Option<PathBuf>) {
        self.image = file.as_ref().map(Picture::from_path);
        self.file = file;
    }
}

/// What goes behind a series' header: its banner, else its cover blurred.
#[derive(Debug, Clone, Default)]
pub struct Header {
    pub banner: Option<Picture>,
    pub backdrop: Option<Picture>,
}

/// A trending manga or novel: its title and the key its cover is cached under.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trend {
    pub title: String,
    pub key: String,
}

#[derive(Clone)]
pub struct Covers {
    dir: PathBuf,
    http: reqwest::Client,
    gate: Arc<Semaphore>,
}

impl Covers {
    pub fn new(dir: PathBuf) -> Covers {
        Covers {
            dir,
            http: hon_core::sources::http_client(),
            gate: Arc::new(Semaphore::new(AT_ONCE)),
        }
    }

    fn base(&self, key: &str) -> PathBuf {
        self.dir.join(file_name(key))
    }

    /// What's known about the series under `key`: from disk, else from AniList by its
    /// linked entry or by `title`. A source's cover kept for it stands in for the one AniList
    /// hasn't got.
    pub async fn get(&self, key: &str, kind: Kind, title: &str, anilist_id: Option<i64>) -> Cover {
        let Some(mut cover) = self.known(key, kind, title, anilist_id).await else {
            return self.kept(key);
        };
        if cover.image.is_none() {
            cover.stand_in(self.kept(key).file);
        }
        cover
    }

    /// The cover a source gave for the series under `key`, if one was kept. Asks AniList
    /// nothing.
    pub fn kept(&self, key: &str) -> Cover {
        let mut cover = Cover {
            unanswered: true,
            ..Cover::default()
        };
        cover.stand_in(Some(self.source_file(key)).filter(|file| file.exists()));
        cover
    }

    /// Keeps the cover a source gave for the series under `key`, and shows it as `cover`.
    pub async fn keep(&self, key: &str, bytes: Vec<u8>, cover: &mut Cover) {
        let file = self.source_file(key);
        if keep_small(bytes, file.clone()).await.is_some() {
            cover.stand_in(Some(file));
        }
    }

    fn source_file(&self, key: &str) -> PathBuf {
        named(&self.base(key), "source.jpg")
    }

    /// What AniList knows about the series under `key`; nothing in it when it has no such
    /// series. `None` on network errors, so it's tried again later.
    async fn known(
        &self,
        key: &str,
        kind: Kind,
        title: &str,
        anilist_id: Option<i64>,
    ) -> Option<Cover> {
        let base = self.base(key);
        if let Some(cover) = load(base.clone()).await {
            return Some(cover);
        }
        let _turn = self.gate.acquire().await;
        let body = match anilist_id {
            Some(id) => json!({ "query": format!("{BY_ID} {FIELDS}"), "variables": { "id": id } }),
            None => {
                let query = by_title(kind);
                json!({ "query": format!("{query} {FIELDS}"), "variables": { "q": title } })
            }
        };
        let media = self.ask(body).await.ok()?["data"]["Media"].clone();
        if media.is_null() {
            let _ = save(&base, &Info::default(), None);
            return Some(Cover::default());
        }
        self.store(&base, &media).await;
        load(base).await
    }

    /// AniList's names for the series under `key`: from disk, else asked by its linked entry
    /// or by `title`. `None` on network errors, so it's asked again later.
    pub async fn names(
        &self,
        key: &str,
        kind: Kind,
        title: &str,
        anilist_id: Option<i64>,
    ) -> Option<Names> {
        let path = self.base(key).with_extension("names");
        if let Ok(bytes) = tokio::fs::read(&path).await
            && let Ok(names) = serde_json::from_slice(&bytes)
        {
            return Some(names);
        }
        let _turn = self.gate.acquire().await;
        let body = match anilist_id {
            Some(id) => json!({ "query": format!("{BY_ID} {NAMES}"), "variables": { "id": id } }),
            None => {
                let query = by_title(kind);
                json!({ "query": format!("{query} {NAMES}"), "variables": { "q": title } })
            }
        };
        let media = self.ask(body).await.ok()?["data"]["Media"].clone();
        let found = Names {
            anilist_id: media["id"].as_i64(),
            names: names(&media),
        };
        let _ = tokio::fs::create_dir_all(&self.dir).await;
        let _ = tokio::fs::write(&path, serde_json::to_vec(&found).ok()?).await;
        Some(found)
    }

    /// The cover of a series in the library folders: the cover image in its folder or its
    /// first book's, else AniList's when `anilist`, else one a source gave, else its first page.
    pub async fn local(&self, key: &str, series: &OnDisk, anilist: bool) -> Cover {
        let mut cover = if anilist {
            self.get(key, series.kind(), series.title(), None).await
        } else {
            self.kept(key)
        };
        let (art, own) = match series {
            OnDisk::Comic(series) => match &series.cover {
                Some(file) => (self.own_cover(key, file).await, true),
                None if cover.image.is_none() => (self.first_page(key, series).await, false),
                None => (None, false),
            },
            OnDisk::Novel(novel) => match novel.books().next() {
                Some(book) => (self.book_cover(key, &book.path).await, true),
                None => (None, false),
            },
        };
        if let Some(file) = art {
            cover.stand_in(Some(file));
            cover.own = own;
            cover.unanswered = false;
        }
        cover
    }

    /// The cover in the EPUB at `file`, kept under `key` until the file changes.
    pub async fn book_cover(&self, key: &str, file: &Path) -> Option<PathBuf> {
        self.kept_small(key, file, |file| {
            hon_core::epub::Book::open(file).ok()?.cover().ok()?
        })
        .await
    }

    /// A series folder's cover image at the size covers are drawn, kept on disk until the
    /// image changes.
    async fn own_cover(&self, key: &str, file: &Path) -> Option<PathBuf> {
        self.kept_small(key, file, |file| std::fs::read(file).ok())
            .await
    }

    /// The image `read` takes from `file`, at the size covers are drawn.
    async fn kept_small(
        &self,
        key: &str,
        file: &Path,
        read: fn(&Path) -> Option<Vec<u8>>,
    ) -> Option<PathBuf> {
        let small = named(&self.base(key), "own.jpg");
        let (from, to) = (file.to_path_buf(), small.clone());
        let made = tokio::task::spawn_blocking(move || {
            let changed = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
            if changed(&to).is_some_and(|at| Some(at) >= changed(&from)) {
                return Some(());
            }
            let img = ::image::load_from_memory(&read(&from)?).ok()?;
            write_jpeg(&to, &img.thumbnail(COVER_SIZE.0, COVER_SIZE.1))
        });
        made.await.ok()?.map(|()| small)
    }

    /// The top of the series' first page, cut to a cover's shape and kept on disk.
    async fn first_page(&self, key: &str, series: &LocalSeries) -> Option<PathBuf> {
        let base = self.base(key);
        let path = named(&base, "page.jpg");
        let first = series.chapters.first()?.path.clone();
        let to = path.clone();
        let made = tokio::task::spawn_blocking(move || {
            // Before art files had extensions.
            let _ = std::fs::rename(named(&base, "page"), &to);
            if to.exists() {
                return Some(());
            }
            let page = hon_core::download::Chapter::open(&first)
                .ok()?
                .page(0)
                .ok()?;
            let img = ::image::load_from_memory(&page).ok()?;
            // A webtoon strip's first page is far taller than a cover.
            let (w, h) = (img.width(), img.height());
            let tall = ((w as f32 * 1.42) as u32).min(h);
            write_jpeg(&to, &img.crop_imm(0, 0, w, tall).thumbnail(360, 512))
        });
        made.await.ok()?.map(|()| path)
    }

    /// What goes behind the header of the series under `key`, whose cover is at `cover`:
    /// its banner, fetched with `fetch` when AniList has one that isn't on disk yet, else
    /// the cover blurred.
    pub async fn header(&self, key: &str, cover: PathBuf, fetch: bool) -> Header {
        let base = self.base(key);
        let banner = match find(&base, Some("banner")) {
            Some(file) => Some(file),
            None if fetch => self.fetch_banner(&base).await,
            None => None,
        };
        if let Some(file) = banner {
            return Header {
                banner: Some(Picture::from_path(file)),
                backdrop: None,
            };
        }
        let soft = tokio::task::spawn_blocking(move || backdrop(&std::fs::read(cover).ok()?));
        Header {
            banner: None,
            backdrop: soft.await.ok().flatten(),
        }
    }

    async fn fetch_banner(&self, base: &Path) -> Option<PathBuf> {
        let meta = tokio::fs::read(base.with_extension("json")).await.ok()?;
        let info: Info = serde_json::from_slice(&meta).ok()?;
        let bytes = self.download(info.banner_url.as_deref()?).await.ok()?;
        write_art(base, Some("banner"), &bytes)
    }

    fn trending_file(&self, kind: Kind) -> PathBuf {
        self.dir.join(match kind {
            Kind::Manga => "trending.json",
            Kind::Novel => "trending-novels.json",
        })
    }

    /// AniList's trending manga or novels as last fetched, and whether that's under
    /// `TRENDING_FOR` seconds old.
    pub async fn saved_trending(&self, kind: Kind) -> Option<(Vec<Trend>, bool)> {
        let bytes = tokio::fs::read(self.trending_file(kind)).await.ok()?;
        let (at, trends) = serde_json::from_slice::<(i64, Vec<Trend>)>(&bytes).ok()?;
        Some((trends, hon_core::db::now() - at < TRENDING_FOR))
    }

    /// AniList's trending manga or novels, fetched now and saved. Their covers are cached as a side
    /// effect, so `get` finds them on disk. Empty when AniList can't be reached.
    pub async fn trending(&self, kind: Kind) -> Vec<Trend> {
        let path = self.trending_file(kind);
        let now = hon_core::db::now();
        let query = match kind {
            Kind::Manga => TRENDING,
            Kind::Novel => TRENDING_NOVELS,
        };
        let Ok(value) = self
            .ask(json!({ "query": format!("{query} {FIELDS}") }))
            .await
        else {
            return Vec::new();
        };
        let mut trends = Vec::new();
        for media in value["data"]["Page"]["media"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let title = &media["title"];
            let Some(title) = title["english"].as_str().or(title["romaji"].as_str()) else {
                continue;
            };
            let key = cover_key(kind, title);
            let base = self.base(&key);
            if !base.with_extension("json").exists() {
                self.store(&base, media).await;
            }
            trends.push(Trend {
                title: title.to_string(),
                key,
            });
        }
        if !trends.is_empty()
            && let Ok(bytes) = serde_json::to_vec(&(now, &trends))
        {
            let _ = tokio::fs::create_dir_all(&self.dir).await;
            let _ = tokio::fs::write(&path, bytes).await;
        }
        trends
    }

    async fn ask(&self, body: Value) -> anyhow::Result<Value> {
        let response = self.http.post(ANILIST).json(&body).send().await?;
        let status = response.status();
        // AniList answers a search with no match as a 404 with `Media: null`.
        if !status.is_success() && status.as_u16() != 404 {
            anyhow::bail!("AniList answered {status}");
        }
        Ok(response.json().await?)
    }

    /// A poster at `url`, as AniList's search links it.
    pub async fn poster(&self, url: &str) -> Option<Picture> {
        let _turn = self.gate.acquire().await.ok()?;
        self.download(url).await.ok().map(Picture::from_bytes)
    }

    async fn download(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        let response = self.http.get(url).send().await?.error_for_status()?;
        Ok(response.bytes().await?.to_vec())
    }

    /// Writes a media's facts and cover to disk. Without the cover nothing is written, so
    /// it's fetched again later.
    async fn store(&self, base: &Path, media: &Value) {
        let cover = &media["coverImage"];
        let Some(url) = cover["extraLarge"].as_str() else {
            return;
        };
        let Ok(bytes) = self.download(url).await else {
            return;
        };
        let info = Info {
            description: media["description"]
                .as_str()
                .map(clean)
                .filter(|d| !d.is_empty()),
            genres: media["genres"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|g| g.as_str().map(str::to_string))
                .collect(),
            score: media["averageScore"].as_u64().map(|s| s as u32),
            status: media["status"]
                .as_str()
                .and_then(status)
                .map(str::to_string),
            year: media["startDate"]["year"].as_i64().map(|y| y as i32),
            author: staff(media, &["Story", "Original"]),
            illustrator: staff(media, &["Illustration", "Art"]),
            color: cover["color"].as_str().map(str::to_string),
            banner_url: media["bannerImage"].as_str().map(str::to_string),
        };
        let _ = save(base, &info, Some(&bytes));
    }
}

/// Who has the first of these roles on a media, as "Story & Art" or "Illustration (vol 1-4)".
fn staff(media: &Value, roles: &[&str]) -> Option<String> {
    let edges = media["staff"]["edges"].as_array()?;
    let has = |role: &str, e: &Value| e["role"].as_str().is_some_and(|r| r.contains(role));
    let edge = roles
        .iter()
        .find_map(|r| edges.iter().find(|e| has(r, e)))?;
    let name = edge["node"]["name"]["full"].as_str()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn by_title(kind: Kind) -> &'static str {
    match kind {
        Kind::Manga => MANGA_BY_TITLE,
        Kind::Novel => NOVEL_BY_TITLE,
    }
}

/// A media's titles and synonyms, normalized as search keys are.
fn names(media: &Value) -> Vec<String> {
    let titles = ["english", "romaji", "native"]
        .into_iter()
        .filter_map(|k| media["title"][k].as_str());
    let synonyms = media["synonyms"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let mut out: Vec<String> = Vec::new();
    for name in titles.chain(synonyms).map(normalize_title) {
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

fn status(s: &str) -> Option<&'static str> {
    Some(match s {
        "FINISHED" => "Finished",
        "RELEASING" => "Ongoing",
        "NOT_YET_RELEASED" => "Upcoming",
        "CANCELLED" => "Cancelled",
        "HIATUS" => "On hiatus",
        _ => return None,
    })
}

/// AniList's description as plain text: tags and the trailing source credit dropped,
/// whitespace collapsed.
fn clean(description: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in description.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&#039;", "'");
    let text = match out.find("(Source:") {
        Some(i) => &out[..i],
        None => &out,
    };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The most memory decoding a cover from a source may take.
const DECODE_CAP: u64 = 256 << 20;

/// Writes an image a source gave to `file`, at the size covers are drawn. `None` when it's
/// no image hon draws, or one too big to be a cover.
pub async fn keep_small(bytes: Vec<u8>, file: PathBuf) -> Option<Picture> {
    let made = tokio::task::spawn_blocking(move || {
        let mut reader = ::image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = ::image::Limits::default();
        limits.max_alloc = Some(DECODE_CAP);
        reader.limits(limits);
        let img = reader.decode().ok()?;
        let fits = img.width() <= COVER_SIZE.0 && img.height() <= COVER_SIZE.1;
        let small = if fits {
            img
        } else {
            img.thumbnail(COVER_SIZE.0, COVER_SIZE.1)
        };
        write_jpeg(&file, &small)?;
        Some(Picture::from_path(&file))
    });
    made.await.ok()?
}

fn write_jpeg(path: &Path, img: &::image::DynamicImage) -> Option<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    img.to_rgb8()
        .save_with_format(path, ::image::ImageFormat::Jpeg)
        .ok()
}

/// A small, soft version of the cover: drawn large, it reads as the cover's colors only.
fn backdrop(bytes: &[u8]) -> Option<Picture> {
    let img = ::image::load_from_memory(bytes).ok()?;
    let small = img.resize_exact(36, 52, ::image::imageops::FilterType::Triangle);
    let soft = ::image::imageops::blur(&small.into_rgba8(), 2.4);
    let (w, h) = soft.dimensions();
    Some(Picture::from_rgba(w, h, soft.into_raw()))
}

/// `base` with `suffix` after a dot. A key's file name has no dots of its own.
fn named(base: &Path, suffix: &str) -> PathBuf {
    let mut name = base.as_os_str().to_owned();
    name.push(".");
    name.push(suffix);
    name.into()
}

/// The art file of `kind` (the cover when `None`) next to `base`, whatever image it is.
fn find(base: &Path, kind: Option<&str>) -> Option<PathBuf> {
    EXTENSIONS
        .iter()
        .map(|ext| match kind {
            Some(kind) => named(base, &format!("{kind}.{ext}")),
            None => named(base, ext),
        })
        .find(|file| file.exists())
}

/// Writes art next to `base`, named for the image it is. `None` when it's no image hon
/// draws.
fn write_art(base: &Path, kind: Option<&str>, bytes: &[u8]) -> Option<PathBuf> {
    let ext = match ::image::guess_format(bytes).ok()? {
        ::image::ImageFormat::Jpeg => "jpg",
        ::image::ImageFormat::Png => "png",
        ::image::ImageFormat::WebP => "webp",
        ::image::ImageFormat::Gif => "gif",
        _ => return None,
    };
    let file = match kind {
        Some(kind) => named(base, &format!("{kind}.{ext}")),
        None => named(base, ext),
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    std::fs::write(&file, bytes).ok()?;
    Some(file)
}

/// Names the art of an entry cached before art files had extensions, as `find` looks for
/// it.
fn name_art(base: &Path) {
    for (old, kind) in [("img", None), ("banner", Some("banner"))] {
        let old = base.with_extension(old);
        if let Ok(bytes) = std::fs::read(&old) {
            let _ = write_art(base, kind, &bytes);
            let _ = std::fs::remove_file(old);
        }
    }
}

fn file_name(key: &str) -> String {
    let name: String = key
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .take(80)
        .collect();
    if name.is_empty() {
        "untitled".into()
    } else {
        name
    }
}

async fn load(base: PathBuf) -> Option<Cover> {
    tokio::task::spawn_blocking(move || cached(&base))
        .await
        .ok()
        .flatten()
}

/// `<base>.json` says what's known; the cover is next to it, named for the image it is.
/// `None` when nothing current is cached.
fn cached(base: &Path) -> Option<Cover> {
    let json = base.with_extension("json");
    let mut meta: Value = serde_json::from_slice(&std::fs::read(&json).ok()?).ok()?;
    if meta["v"].as_u64() == Some(UNNAMED) {
        name_art(base);
        meta["v"] = VERSION.into();
        std::fs::write(&json, meta.to_string()).ok()?;
    }
    if meta["v"].as_u64() != Some(VERSION) {
        return None;
    }
    let info: Info = serde_json::from_value(meta).ok()?;
    let file = find(base, None);
    Some(Cover {
        image: file.as_ref().map(Picture::from_path),
        banner: None,
        backdrop: None,
        color: info.color.as_deref().and_then(parse_hex),
        info,
        own: false,
        unanswered: false,
        file,
    })
}

fn save(base: &Path, info: &Info, cover: Option<&[u8]>) -> anyhow::Result<()> {
    if let Some(dir) = base.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if let Some(bytes) = cover {
        write_art(base, None, bytes).context("the cover isn't an image hon draws")?;
    }
    let mut meta = serde_json::to_value(info)?;
    meta["v"] = VERSION.into();
    std::fs::write(base.with_extension("json"), meta.to_string())?;
    Ok(())
}

pub fn parse_hex(s: &str) -> Option<Color> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    Some(Color::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_folders_own_cover_is_marked_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cover.png");
        std::fs::write(&file, hon_core::download::test_images::png()).unwrap();
        let covers = Covers::new(dir.path().join("cache"));
        let mut series = LocalSeries {
            title: "T".into(),
            path: dir.path().to_path_buf(),
            chapters: Vec::new(),
            cover: Some(file),
        };
        let cover = covers
            .local("t", &OnDisk::Comic(series.clone()), false)
            .await;
        assert!(cover.image.is_some() && cover.own);
        series.cover = None;
        let without = OnDisk::Comic(series);
        assert!(!covers.local("t", &without, false).await.own);
    }

    /// A source's cover shows where AniList has none or didn't answer, also after a restart,
    /// and never in place of AniList's.
    #[tokio::test]
    async fn a_sources_cover_stands_in_for_anilists() {
        let dir = tempfile::tempdir().unwrap();
        let covers = Covers::new(dir.path().to_path_buf());
        let png = hon_core::download::test_images::png;
        assert!(covers.kept("t").image.is_none());
        covers
            .keep("t", b"no image".to_vec(), &mut Cover::default())
            .await;
        assert!(covers.kept("t").image.is_none());

        let mut cover = Cover::default();
        covers.keep("t", png(), &mut cover).await;
        assert!(cover.image.is_some() && cover.wants_header().is_some());

        let covers = Covers::new(dir.path().to_path_buf());
        let kept = covers.kept("t");
        assert!(kept.image == cover.image && kept.unanswered);

        // AniList has no such series.
        let base = covers.base("t");
        save(&base, &Info::default(), None).unwrap();
        let got = covers.get("t", Kind::Manga, "T", None).await;
        assert!(got.image == cover.image && !got.unanswered);

        save(&base, &Info::default(), Some(&png())).unwrap();
        let got = covers.get("t", Kind::Manga, "T", None).await;
        assert_eq!(got.file, Some(dir.path().join("t.png")));
    }

    /// A saved trending list comes back whatever its age, with whether it's still fresh.
    #[tokio::test]
    async fn saved_trending_comes_back_old_or_new() {
        let dir = tempfile::tempdir().unwrap();
        let covers = Covers::new(dir.path().to_path_buf());
        assert_eq!(covers.saved_trending(Kind::Manga).await, None);
        let trends = vec![Trend {
            title: "Blue Box".into(),
            key: "blue-box".into(),
        }];
        let now = hon_core::db::now();
        for (at, fresh) in [(now - 60, true), (now - TRENDING_FOR - 60, false)] {
            let bytes = serde_json::to_vec(&(at, &trends)).unwrap();
            std::fs::write(dir.path().join("trending.json"), bytes).unwrap();
            let saved = covers.saved_trending(Kind::Manga).await;
            assert_eq!(saved, Some((trends.clone(), fresh)));
            assert_eq!(covers.saved_trending(Kind::Novel).await, None);
        }
    }

    #[test]
    fn hex_colors_parse() {
        assert_eq!(parse_hex("#ff8000"), Some(Color::from_rgb8(255, 128, 0)));
        assert_eq!(parse_hex("ff8000"), None);
        assert_eq!(parse_hex("#fff"), None);
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_name("solo leveling"), "solo-leveling");
        assert_eq!(file_name("../x"), "---x");
        assert_eq!(file_name(""), "untitled");
    }

    #[test]
    fn staff_are_found_by_their_role() {
        let edge =
            |role: &str, name: &str| json!({ "role": role, "node": { "name": { "full": name } } });
        let media = json!({ "staff": { "edges": [
            edge("Illustration", "Touko Shino"), edge("Story", "Natsu Hyuuga"),
            edge("Translator (English)", "Someone"),
        ] } });
        let found = |roles: &[&str]| staff(&media, roles);
        assert_eq!(
            found(&["Story", "Original"]).as_deref(),
            Some("Natsu Hyuuga")
        );
        assert_eq!(
            found(&["Illustration", "Art"]).as_deref(),
            Some("Touko Shino")
        );
        assert_eq!(found(&["Editing"]), None);
        assert_eq!(staff(&json!({}), &["Story"]), None);
    }

    #[test]
    fn descriptions_lose_their_markup_and_source_credit() {
        let raw =
            "A boy meets a girl.<br><br>\n<i>They</i> talk &amp; laugh.\n\n(Source: Kodansha)";
        assert_eq!(clean(raw), "A boy meets a girl. They talk & laugh.");
        assert_eq!(clean(""), "");
    }

    #[test]
    fn what_is_known_round_trips_and_old_entries_are_refetched() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("x");
        assert!(cached(&base).is_none());

        save(&base, &Info::default(), None).unwrap();
        let miss = cached(&base).unwrap();
        assert!(miss.image.is_none() && miss.color.is_none(), "a known miss");
        assert!(miss.wants_header().is_none(), "no cover to blur");

        let info = Info {
            description: Some("About it.".into()),
            genres: vec!["Romance".into()],
            score: Some(84),
            status: Some("Ongoing".into()),
            year: Some(2021),
            author: Some("A. Writer".into()),
            illustrator: None,
            color: Some("#102030".into()),
            banner_url: Some("https://example.invalid/b.jpg".into()),
        };
        assert!(save(&base, &info, Some(b"img")).is_err(), "not an image");
        save(&base, &info, Some(&hon_core::download::test_images::png())).unwrap();
        let cover = cached(&base).unwrap();
        assert_eq!(
            cover.image,
            Some(Picture::from_path(dir.path().join("x.png")))
        );
        assert_eq!(cover.color, Some(Color::from_rgb8(0x10, 0x20, 0x30)));
        assert_eq!(cover.info, info);
        assert_eq!(cover.wants_header(), Some(dir.path().join("x.png")));

        std::fs::write(base.with_extension("json"), r##"{"color":"#102030"}"##).unwrap();
        assert!(
            cached(&base).is_none(),
            "written before the facts were kept"
        );
    }

    #[test]
    fn art_cached_without_an_extension_is_named_for_what_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("x");
        std::fs::write(base.with_extension("json"), r#"{"v":2,"genres":["Drama"]}"#).unwrap();
        std::fs::write(
            base.with_extension("img"),
            hon_core::download::test_images::jpeg_rgb(),
        )
        .unwrap();
        std::fs::write(
            base.with_extension("banner"),
            hon_core::download::test_images::png(),
        )
        .unwrap();

        let cover = cached(&base).unwrap();
        assert_eq!(cover.info.genres, ["Drama"]);
        assert_eq!(cover.file, Some(dir.path().join("x.jpg")));
        assert_eq!(
            find(&base, Some("banner")),
            Some(dir.path().join("x.banner.png"))
        );
        assert!(!base.with_extension("img").exists() && !base.with_extension("banner").exists());
        assert!(cached(&base).is_some(), "and reads the same the next time");
    }
}

/// Search results AniList says are one series: the same entry, with a title of each among
/// its names, as when two sources title a series differently (one by its English name, one
/// by a synonym). Each such pair is joined into the first, which keeps its title. `None`
/// when nothing joins.
pub fn join_same_series(
    groups: &[TitleGroup],
    info: impl Fn(&TitleGroup) -> Option<Names>,
) -> Option<Vec<TitleGroup>> {
    let mut out: Vec<TitleGroup> = Vec::new();
    let mut seen: Vec<Option<Names>> = Vec::new();
    let mut joined = false;
    for g in groups {
        let mine = info(g).filter(|i| i.anilist_id.is_some());
        let named = |g: &TitleGroup, i: &Names| g.keys.iter().any(|k| i.names.contains(k));
        let into = mine.as_ref().and_then(|i| {
            out.iter().zip(&seen).position(|(o, theirs)| {
                theirs
                    .as_ref()
                    .is_some_and(|t| t.anilist_id == i.anilist_id)
                    && o.kind == g.kind
                    && named(o, i)
                    && named(g, i)
                    && o.sources
                        .iter()
                        .all(|s| g.source(&s.manga.source).is_none())
            })
        });
        match into {
            Some(at) => {
                let o = &mut out[at];
                for key in &g.keys {
                    if !o.keys.contains(key) {
                        o.keys.push(key.clone());
                    }
                }
                o.sources.extend(g.sources.iter().cloned());
                o.sources.sort_by_key(|s| std::cmp::Reverse(s.latest));
                for id in &g.unavailable {
                    if !o.unavailable.contains(id) && o.source(id).is_none() {
                        o.unavailable.push(id.clone());
                    }
                }
                joined = true;
            }
            None => {
                out.push(g.clone());
                seen.push(mine);
            }
        }
    }
    joined.then_some(out)
}

#[cfg(test)]
mod join_tests {
    use hon_core::model::{ChapterNo, ChapterRef, MangaRef, SourceId};
    use hon_core::search::SourceSummary;

    use super::*;

    fn group(title: &str, source: &str) -> TitleGroup {
        let source = SourceId::new(source, source);
        let manga = MangaRef {
            source: source.clone(),
            id: title.into(),
            title: title.into(),
            alt_titles: Vec::new(),
            url: String::new(),
        };
        let chapter = ChapterRef {
            source,
            id: "1".into(),
            number: ChapterNo::parse("120").unwrap(),
            title: None,
            published: None,
        };
        TitleGroup {
            kind: Kind::Manga,
            keys: vec![normalize_title(title)],
            title: title.into(),
            sources: vec![SourceSummary::new(manga, vec![chapter])],
            unavailable: Vec::new(),
        }
    }

    fn info(id: i64, names: &[&str]) -> Names {
        Names {
            anilist_id: Some(id),
            names: names.iter().map(|n| normalize_title(n)).collect(),
        }
    }

    const SEEN: &str = "The Mortifying Ordeal of Being Seen";
    const NEXT_TO: &str = "The Person Sitting Next to Me Looking at Me with Perverted Eyes";

    #[test]
    fn two_names_for_one_series_become_one_result() {
        let groups = vec![group(SEEN, "weebcentral"), group(NEXT_TO, "mangakatana")];
        let names = info(177096, &[SEEN, NEXT_TO]);
        let joined = join_same_series(&groups, |_| Some(names.clone())).unwrap();
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].title, SEEN);
        assert_eq!(joined[0].sources.len(), 2);
        assert!(joined[0].keys.contains(&normalize_title(NEXT_TO)));
    }

    #[test]
    fn a_guess_anilist_made_joins_nothing() {
        // AniList found the same entry for both, but only one title is among its names: the
        // other search was a near miss.
        let groups = vec![
            group(SEEN, "weebcentral"),
            group("Something Else", "mangakatana"),
        ];
        let names = info(177096, &[SEEN]);
        assert!(join_same_series(&groups, |_| Some(names.clone())).is_none());
    }

    #[test]
    fn different_entries_or_the_same_source_stay_apart() {
        let groups = vec![group(SEEN, "weebcentral"), group(NEXT_TO, "mangakatana")];
        let by_title = |g: &TitleGroup| {
            Some(if g.title == SEEN {
                info(1, &[SEEN, NEXT_TO])
            } else {
                info(2, &[SEEN, NEXT_TO])
            })
        };
        assert!(join_same_series(&groups, by_title).is_none());
        let same_source = vec![group(SEEN, "weebcentral"), group(NEXT_TO, "weebcentral")];
        let names = info(177096, &[SEEN, NEXT_TO]);
        assert!(join_same_series(&same_source, |_| Some(names.clone())).is_none());
    }
}
