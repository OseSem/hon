pub mod cbz;
mod epub;
pub mod pdf;

use std::ffi::OsString;
use std::fs;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, ensure};
use futures::{StreamExt, TryStreamExt};

pub(crate) use epub::CHAPTER_META;
pub use epub::{book_title, export};

use crate::comicinfo::ComicInfo;
use crate::model::{ChapterNo, ChapterRef, Kind};
use crate::sources::Source;

/// What a downloaded chapter is saved as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Pdf,
    Cbz,
    Images,
    /// What a novel's chapters are always saved as, whatever is configured for manga.
    #[cfg_attr(feature = "clap", clap(skip))]
    #[serde(skip)]
    Epub,
}

impl Format {
    /// The format for a series of `kind`, with `self` the one configured for manga.
    pub fn for_kind(self, kind: Kind) -> Format {
        match kind {
            Kind::Manga => self,
            Kind::Novel => Format::Epub,
        }
    }

    fn kind(self) -> Kind {
        match self {
            Format::Epub => Kind::Novel,
            _ => Kind::Manga,
        }
    }
}

const MAX_NAME_CHARS: usize = 120;
/// Linux and macOS cap a file name at 255 bytes, and the chapter's file name adds
/// " - Vol <n> Ch <n>.epub.part" to the title.
const MAX_NAME_BYTES: usize = 220;
const PAGES_IN_FLIGHT: usize = 4;
const RETRY_DELAY: Duration = Duration::from_millis(500);

/// File-name-safe on every OS (Windows rules), so paths match across machines.
pub fn sanitize(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"/\:*?"<>|"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let unreserved = escape_reserved(&collapsed);
    let mut capped: String = unreserved.chars().take(MAX_NAME_CHARS).collect();
    while capped.len() > MAX_NAME_BYTES {
        capped.pop();
    }
    let trimmed = capped.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        "untitled".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Windows refuses device names (`CON`, `com1.txt`, …) as file stems; append `_` to the stem.
fn escape_reserved(name: &str) -> String {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && matches!(upper.as_bytes()[3], b'1'..=b'9'));
    if reserved {
        format!("{stem}_{}", &name[stem.len()..])
    } else {
        name.to_string()
    }
}

pub fn chapter_path(
    download_dir: &Path,
    series_title: &str,
    ch: ChapterNo,
    fmt: Format,
) -> PathBuf {
    let stem = format!("{} - {ch:#}", sanitize(series_title));
    let name = match fmt {
        Format::Pdf => format!("{stem}.pdf"),
        Format::Cbz => format!("{stem}.cbz"),
        Format::Images => stem,
        Format::Epub => format!("{stem}.epub"),
    };
    series_dir(download_dir, series_title).join(name)
}

/// The folder in a series' download folder that pages saved from the reader go to.
pub const SAVED_PAGES: &str = "Saved pages";

/// The folder a series' chapters download into.
pub fn series_dir(download_dir: &Path, series_title: &str) -> PathBuf {
    download_dir.join(sanitize(series_title))
}

/// The chapter `path` is, when it's one of `series_title`'s chapters as `chapter_path`
/// names them.
pub fn chapter_of(download_dir: &Path, series_title: &str, path: &Path) -> Option<ChapterNo> {
    if path.parent()? != series_dir(download_dir, series_title) {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    let stem = [".pdf", ".cbz", ".epub"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .unwrap_or(name);
    let number = stem.strip_prefix(&format!("{} - ", sanitize(series_title)))?;
    let parse = |n: &str| ChapterNo::parse(n);
    match number.strip_prefix("Vol ") {
        Some(rest) => {
            let (volume, number) = rest.split_once(" Ch ")?;
            Some(parse(number)?.in_volume(parse(volume)?))
        }
        None => parse(number.strip_prefix("Ch ")?),
    }
}

/// Every downloaded chapter of the manga or novel `series_title`, in chapter order, with its
/// file. A chapter on disk in more than one format is listed once.
pub fn downloaded(
    download_dir: &Path,
    series_title: &str,
    kind: Kind,
) -> Vec<(ChapterNo, PathBuf)> {
    let Ok(entries) = fs::read_dir(series_dir(download_dir, series_title)) else {
        return Vec::new();
    };
    let mut found: Vec<(ChapterNo, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_none_or(|ext| ext != "part"))
        // A novel and the manga made from it share a folder.
        .filter(|p| p.extension().is_some_and(|ext| ext == "epub") == (kind == Kind::Novel))
        .filter_map(|p| Some((chapter_of(download_dir, series_title, &p)?, p)))
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    found.dedup_by(|a, b| a.0 == b.0);
    found
}

/// Archives read through bsdtar (libarchive): RAR, 7-Zip and tar comics.
const BSDTAR_EXTENSIONS: [&str; 6] = ["cbr", "rar", "cb7", "7z", "cbt", "tar"];

/// Whether `Chapter::open` reads files with this name: PDFs, zip, RAR, 7-Zip and tar comics.
pub fn is_chapter_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    ["pdf", "cbz", "zip"].contains(&ext.as_str()) || BSDTAR_EXTENSIONS.contains(&ext.as_str())
}

/// Whether the file is an image, going by its name.
pub fn is_image_file(path: &Path) -> bool {
    image::ImageFormat::from_path(path).is_ok()
}

/// A chapter open for reading: a PDF, a comic archive or a folder of images. Pages of zip
/// archives and image folders stay on disk until asked for, so a long chapter is never in
/// memory whole.
pub struct Chapter(Pages);

enum Pages {
    Zip(cbz::Zip<Box<dyn ReadSeek>>),
    Images(Vec<PathBuf>),
    /// A PDF's images, which come out of the parsed document in one go.
    Memory(Vec<Vec<u8>>),
}

trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

impl Chapter {
    pub fn open(path: &Path) -> anyhow::Result<Chapter> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let zip = |archive: Box<dyn ReadSeek>| cbz::Zip::open(archive).map(Pages::Zip);
        let pages = if path.is_dir() {
            image_files(path).map(Pages::Images)
        } else {
            match ext.as_deref() {
                Some("pdf") => pdf::read_pdf(path).map(Pages::Memory),
                Some("cbz" | "zip") => fs::File::open(path)
                    .map_err(Into::into)
                    .and_then(|file| zip(Box::new(BufReader::new(file)))),
                Some(ext) if BSDTAR_EXTENSIONS.contains(&ext) => {
                    repack_with_bsdtar(path).and_then(|bytes| zip(Box::new(Cursor::new(bytes))))
                }
                _ => anyhow::bail!("not a chapter hon can read"),
            }
        }
        .with_context(|| format!("reading {}", path.display()))?;
        let chapter = Chapter(pages);
        ensure!(chapter.len() > 0, "{} has no pages", path.display());
        Ok(chapter)
    }

    /// How many pages it has; never none.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        match &self.0 {
            Pages::Zip(zip) => zip.len(),
            Pages::Images(files) => files.len(),
            Pages::Memory(pages) => pages.len(),
        }
    }

    /// A page's bytes, counted from 0.
    pub fn page(&mut self, page: usize) -> anyhow::Result<Vec<u8>> {
        match &mut self.0 {
            Pages::Zip(zip) => zip.page(page),
            Pages::Images(files) => Ok(fs::read(files.get(page).context("no such page")?)?),
            Pages::Memory(pages) => pages.get(page).cloned().context("no such page"),
        }
    }
}

/// Has bsdtar repack the archive as an uncompressed zip on stdout.
fn repack_with_bsdtar(path: &Path) -> anyhow::Result<Vec<u8>> {
    // macOS and Windows ship bsdtar as `tar`; on Linux `tar` is GNU tar, which can't.
    let programs: &[&str] = if cfg!(target_os = "linux") {
        &["bsdtar"]
    } else {
        &["bsdtar", "tar"]
    };
    let mut input = OsString::from("@");
    input.push(path.as_os_str());
    for program in programs {
        let output = std::process::Command::new(program)
            .args(["-c", "-f", "-", "--format", "zip"])
            .args(["--options", "zip:compression=store"])
            .arg(&input)
            .stdin(std::process::Stdio::null())
            .output();
        match output {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("running {program}")),
            Ok(out) if !out.status.success() => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                anyhow::bail!("{program} couldn't open it: {}", stderr.trim());
            }
            Ok(out) => return Ok(out.stdout),
        }
    }
    anyhow::bail!(
        "reading .cbr, .cb7 and .cbt files needs bsdtar; install libarchive-tools (or bsdtar)"
    )
}

/// The images in a folder, in page order. A file's first bytes say whether it's one.
fn image_files(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort_by_cached_key(|p| natural(&p.file_name().unwrap_or_default().to_string_lossy()));
    let is_image = |path: &PathBuf| {
        let mut head = Vec::new();
        let read = fs::File::open(path).and_then(|f| f.take(16).read_to_end(&mut head));
        read.is_ok() && image::guess_format(&head).is_ok()
    };
    files.retain(is_image);
    Ok(files)
}

/// A sort key that orders runs of digits by value: `page2` before `page10`.
pub(crate) fn natural(name: &str) -> Vec<(String, u64)> {
    let mut key = Vec::new();
    let mut text = String::new();
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_ascii_digit() {
            text.extend(c.to_lowercase());
            continue;
        }
        let mut digits = c.to_string();
        while let Some(d) = chars.next_if(char::is_ascii_digit) {
            digits.push(d);
        }
        key.push((
            std::mem::take(&mut text),
            digits.parse().unwrap_or(u64::MAX),
        ));
    }
    key.push((text, 0));
    key
}

/// The chapter's file on disk in any format for the kind `preferred` is for, preferring that
/// one.
pub fn existing_download(
    download_dir: &Path,
    series_title: &str,
    ch: ChapterNo,
    preferred: Format,
) -> Option<PathBuf> {
    [preferred, Format::Pdf, Format::Cbz, Format::Images]
        .into_iter()
        .filter(|fmt| fmt.kind() == preferred.kind())
        .map(|fmt| chapter_path(download_dir, series_title, ch, fmt))
        .find(|path| path.exists())
}

/// Downloads `ch` of `series_title` from `source` into `dest`, in `fmt`.
/// `on_progress(done, total)` runs after each page, or each image of a novel's text.
pub async fn download_chapter(
    source: &dyn Source,
    series_title: &str,
    ch: &ChapterRef,
    fmt: Format,
    dest: &Path,
    on_progress: impl Fn(usize, usize),
) -> anyhow::Result<()> {
    if fmt == Format::Epub {
        return epub::download(source, series_title, ch, dest, on_progress).await;
    }
    let pages = fetch_pages(source, ch, on_progress).await?;
    let info = ComicInfo::of(series_title, ch, source);
    let dest = dest.to_path_buf();
    tokio::task::spawn_blocking(move || write_chapter(&pages, fmt, &dest, &info)).await?
}

/// Downloads every page of `ch` in order, a few at a time, retrying each page once.
/// `on_progress(done, total)` runs after each page.
pub async fn fetch_pages(
    source: &dyn Source,
    ch: &ChapterRef,
    on_progress: impl Fn(usize, usize),
) -> anyhow::Result<Vec<Vec<u8>>> {
    let pages = source
        .pages(ch)
        .await
        .with_context(|| format!("listing pages of chapter {}", ch.number))?;
    let total = pages.len();
    let done = AtomicUsize::new(0);
    let (done, on_progress) = (&done, &on_progress);
    // Owned pages, so the future is `Send` for a spawned task: a closure taking `&PageRef`
    // isn't general enough for that.
    futures::stream::iter(pages.into_iter().enumerate())
        .map(|(i, page)| async move {
            let bytes = match source.fetch_page(&page).await {
                Ok(bytes) => bytes,
                Err(first) => {
                    tokio::time::sleep(RETRY_DELAY).await;
                    source.fetch_page(&page).await.with_context(|| {
                        format!(
                            "downloading page {} of {total} ({}); first attempt: {first:#}",
                            i + 1,
                            page.url
                        )
                    })?
                }
            };
            on_progress(done.fetch_add(1, Ordering::SeqCst) + 1, total);
            Ok(bytes)
        })
        .buffered(PAGES_IN_FLIGHT)
        .try_collect()
        .await
}

/// Writes to a `.part` sibling and renames it into place, so a failed write
/// never leaves anything that looks downloaded. Only a cbz has a place for `info`.
pub fn write_chapter(
    pages: &[Vec<u8>],
    fmt: Format,
    dest: &Path,
    info: &ComicInfo,
) -> anyhow::Result<()> {
    ensure!(!pages.is_empty(), "chapter has no pages");
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let part = part_path(dest);
    remove_path(&part);
    let result = match fmt {
        Format::Pdf => pdf::write_pdf(pages, &part),
        Format::Cbz => cbz::write_cbz(pages, info, &part),
        Format::Images => write_images(pages, &part),
        Format::Epub => anyhow::bail!("a novel's chapter has text, not pages"),
    }
    .and_then(|()| {
        if fmt == Format::Images && dest.is_dir() {
            fs::remove_dir_all(dest).with_context(|| format!("replacing {}", dest.display()))?;
        }
        fs::rename(&part, dest).with_context(|| format!("moving into {}", dest.display()))
    });
    if result.is_err() {
        remove_path(&part);
    }
    result.with_context(|| format!("writing {}", dest.display()))
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().map(OsString::from).unwrap_or_default();
    name.push(".part");
    dest.with_file_name(name)
}

/// Deletes a downloaded chapter: its file, or its folder of images.
pub fn delete_chapter(path: &Path) -> anyhow::Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
    .with_context(|| format!("deleting {}", path.display()))
}

fn remove_path(path: &Path) {
    let _ = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
}

fn write_images(pages: &[Vec<u8>], dir: &Path) -> anyhow::Result<()> {
    fs::create_dir(dir)?;
    for (i, bytes) in pages.iter().enumerate() {
        fs::write(dir.join(page_name(i, bytes)?), bytes)?;
    }
    Ok(())
}

/// `001.jpg`, `002.png`, … with the extension taken from the image bytes.
fn page_name(index: usize, bytes: &[u8]) -> anyhow::Result<String> {
    let format = image::guess_format(bytes)
        .with_context(|| format!("page {} is not a recognised image", index + 1))?;
    let ext = format.extensions_str().first().copied().unwrap_or("img");
    Ok(format!("{:03}.{ext}", index + 1))
}

#[cfg(any(test, feature = "test-util"))]
pub mod test_images {
    use std::io::Cursor;

    use image::{DynamicImage, GrayImage, ImageFormat, RgbImage};

    fn encode(img: DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    pub fn jpeg_rgb() -> Vec<u8> {
        let img = RgbImage::from_fn(40, 60, |x, y| image::Rgb([x as u8 * 6, y as u8 * 4, 128]));
        encode(DynamicImage::ImageRgb8(img), ImageFormat::Jpeg)
    }

    pub fn jpeg_gray() -> Vec<u8> {
        let img = GrayImage::from_fn(30, 20, |x, _| image::Luma([x as u8 * 8]));
        encode(DynamicImage::ImageLuma8(img), ImageFormat::Jpeg)
    }

    pub fn png() -> Vec<u8> {
        let img = RgbImage::from_fn(50, 70, |x, y| image::Rgb([x as u8, y as u8, 0]));
        encode(DynamicImage::ImageRgb8(img), ImageFormat::Png)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::comicinfo::NOTHING;
    use crate::model::test_ids::*;
    use crate::model::{MangaRef, PageRef, SourceId};

    fn ch(s: &str) -> ChapterNo {
        ChapterNo::parse(s).unwrap()
    }

    /// Every page of a chapter, in order.
    fn read_chapter(path: &Path) -> anyhow::Result<Vec<Vec<u8>>> {
        let mut chapter = Chapter::open(path)?;
        (0..chapter.len()).map(|page| chapter.page(page)).collect()
    }

    #[test]
    fn tar_and_upper_case_archives_read_through_bsdtar() {
        let has_bsdtar = std::process::Command::new("bsdtar")
            .arg("--version")
            .output()
            .is_ok();
        if !has_bsdtar {
            eprintln!("skipped: no bsdtar");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let pages = dir.path().join("pages");
        fs::create_dir(&pages).unwrap();
        let images = [test_images::png(), test_images::jpeg_rgb()];
        fs::write(pages.join("p10.png"), &images[1]).unwrap();
        fs::write(pages.join("p2.png"), &images[0]).unwrap();
        let cbt = dir.path().join("c.CBT");
        let made = std::process::Command::new("bsdtar")
            .arg("-cf")
            .arg(&cbt)
            .arg("-C")
            .arg(&pages)
            .args(["p10.png", "p2.png"])
            .status()
            .unwrap();
        assert!(made.success());
        assert!(is_chapter_file(&cbt));
        assert_eq!(read_chapter(&cbt).unwrap(), images, "in natural order");

        let cbz = dir.path().join("c.CBZ");
        write_chapter(&images, Format::Cbz, &cbz, &NOTHING).unwrap();
        assert_eq!(read_chapter(&cbz).unwrap(), images);
    }

    #[test]
    fn chapter_of_inverts_chapter_path() {
        let dl = Path::new("/dl");
        for n in ["1", "10.5", "190"] {
            for fmt in [Format::Pdf, Format::Cbz, Format::Images, Format::Epub] {
                let path = chapter_path(dl, "Re:Zero", ch(n), fmt);
                assert_eq!(chapter_of(dl, "Re:Zero", &path), Some(ch(n)), "{path:?}");
            }
        }
        let other_series = chapter_path(dl, "Re:Zero Ex", ch("3"), Format::Cbz);
        assert_eq!(chapter_of(dl, "Re:Zero", &other_series), None);
        let elsewhere = Path::new("/elsewhere/Re_Zero/Re_Zero - Ch 3.cbz");
        assert_eq!(chapter_of(dl, "Re:Zero", elsewhere), None);
        let page = Path::new("/dl/Re_Zero/Re_Zero - Ch 3.cbz/001.jpg");
        assert_eq!(chapter_of(dl, "Re:Zero", page), None);
        let unknown_ext = Path::new("/dl/Re_Zero/Re_Zero - Ch 3.zip");
        assert_eq!(chapter_of(dl, "Re:Zero", unknown_ext), None);
        assert_eq!(series_dir(dl, "Re:Zero"), Path::new("/dl/Re_Zero"));
    }

    #[test]
    fn sanitize_windows_illegal() {
        assert_eq!(sanitize("Re:Zero"), "Re_Zero");
        assert_eq!(sanitize("Fate/Zero"), "Fate_Zero");
        assert_eq!(sanitize("What?. "), "What_");
        assert_eq!(sanitize("   "), "untitled");
        assert_eq!(sanitize(r#"a\b*c"d<e>f|g"#), "a_b_c_d_e_f_g");
        assert_eq!(sanitize("  Solo   Leveling\u{7}  "), "Solo Leveling_");
        assert_eq!(sanitize("...").as_str(), "untitled");
        assert_eq!(sanitize(&"x".repeat(200)).chars().count(), 120);
    }

    #[test]
    fn sanitize_windows_reserved_names() {
        assert_eq!(sanitize("CON"), "CON_");
        assert_eq!(sanitize("nul"), "nul_");
        assert_eq!(sanitize("Com1.x"), "Com1_.x");
        assert_eq!(sanitize("LPT9 ."), "LPT9_");
        assert_eq!(sanitize("AUX..."), "AUX_");
        assert_eq!(sanitize("COM0"), "COM0");
        assert_eq!(sanitize("CONAN"), "CONAN");
        assert_eq!(sanitize("Con Man"), "Con Man");
    }

    #[test]
    fn sanitize_caps_long_cjk_titles_in_bytes() {
        let name = sanitize(&"漫".repeat(120));
        assert!(name.len() <= MAX_NAME_BYTES);
        assert_eq!(name, "漫".repeat(MAX_NAME_BYTES / 3));
        assert_eq!(sanitize(&"a".repeat(200)), "a".repeat(MAX_NAME_CHARS));
    }

    #[test]
    fn chapter_path_layout() {
        let dir = Path::new("/d");
        assert_eq!(
            chapter_path(dir, "Re:Zero", ch("10.5"), Format::Pdf),
            Path::new("/d/Re_Zero/Re_Zero - Ch 10.5.pdf")
        );
        assert_eq!(
            chapter_path(dir, "Re:Zero", ch("112"), Format::Cbz),
            Path::new("/d/Re_Zero/Re_Zero - Ch 112.cbz")
        );
        assert_eq!(
            chapter_path(dir, "Re:Zero", ch("10.5"), Format::Images),
            Path::new("/d/Re_Zero/Re_Zero - Ch 10.5")
        );
    }

    #[test]
    fn no_partial_file_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let pages = vec![test_images::jpeg_rgb(), b"not an image".to_vec()];
        for (fmt, name) in [
            (Format::Pdf, "c.pdf"),
            (Format::Cbz, "c.cbz"),
            (Format::Images, "c"),
        ] {
            let dest = dir.path().join("series").join(name);
            assert!(
                write_chapter(&pages, fmt, &dest, &NOTHING).is_err(),
                "{fmt:?}"
            );
            assert!(!dest.exists(), "{fmt:?}");
        }
        let left: Vec<_> = std::fs::read_dir(dir.path().join("series"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn write_chapter_images_folder() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("s").join("s - Ch 1");
        let pages = vec![test_images::jpeg_rgb(), test_images::png()];
        write_chapter(&pages, Format::Images, &dest, &NOTHING).unwrap();
        let mut names: Vec<_> = std::fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["001.jpg", "002.png"]);
        assert_eq!(std::fs::read(dest.join("002.png")).unwrap(), pages[1]);
    }

    #[test]
    fn a_novels_downloads_stay_apart_from_the_mangas() {
        let dir = tempfile::tempdir().unwrap();
        let key = |n: &str| ChapterNo::parse_key(n).unwrap();
        let path = |n: &str, fmt| chapter_path(dir.path(), "Overlord", key(n), fmt);
        let novel = path("3:7.5", Format::Epub);
        assert!(novel.ends_with("Overlord/Overlord - Vol 3 Ch 7.5.epub"));
        std::fs::create_dir_all(novel.parent().unwrap()).unwrap();
        for file in [&novel, &path("7", Format::Epub), &path("7", Format::Cbz)] {
            std::fs::write(file, b"x").unwrap();
        }
        let found = |kind| -> Vec<ChapterNo> {
            let all = downloaded(dir.path(), "Overlord", kind);
            all.into_iter().map(|(n, _)| n).collect()
        };
        assert_eq!(found(Kind::Novel), [key("3:7.5"), key("7")]);
        assert_eq!(found(Kind::Manga), [key("7")]);
        let find = |fmt| existing_download(dir.path(), "Overlord", key("7"), fmt);
        assert_eq!(find(Format::Epub), Some(path("7", Format::Epub)));
        assert_eq!(find(Format::Pdf), Some(path("7", Format::Cbz)));
    }

    #[test]
    fn existing_download_finds_any_format_preferring_configured() {
        let dir = tempfile::tempdir().unwrap();
        let find = |n: &str, preferred| existing_download(dir.path(), "Re:Zero", ch(n), preferred);
        assert_eq!(find("3", Format::Pdf), None);
        let cbz = chapter_path(dir.path(), "Re:Zero", ch("3"), Format::Cbz);
        write_chapter(&[test_images::jpeg_rgb()], Format::Cbz, &cbz, &NOTHING).unwrap();
        assert_eq!(find("3", Format::Images), Some(cbz.clone()));
        assert_eq!(find("4", Format::Cbz), None);

        let pdf = chapter_path(dir.path(), "Re:Zero", ch("3"), Format::Pdf);
        write_chapter(&[test_images::jpeg_rgb()], Format::Pdf, &pdf, &NOTHING).unwrap();
        assert_eq!(find("3", Format::Cbz), Some(cbz));
        assert_eq!(find("3", Format::Images), Some(pdf));
    }

    struct FakeSource {
        pages: usize,
        failed_once: AtomicBool,
    }

    #[async_trait::async_trait]
    impl Source for FakeSource {
        fn id(&self) -> SourceId {
            alpha()
        }
        fn language(&self) -> Option<&str> {
            Some("en")
        }
        async fn search(&self, _: &str) -> anyhow::Result<Vec<MangaRef>> {
            unimplemented!()
        }
        async fn chapters(&self, _: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
            unimplemented!()
        }
        async fn pages(&self, _: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
            Ok((0..self.pages)
                .map(|i| PageRef { url: i.to_string() })
                .collect())
        }
        async fn fetch_page(&self, page: &PageRef) -> anyhow::Result<Vec<u8>> {
            let i: u64 = page.url.parse().unwrap();
            // Later pages finish first; page 2 fails on its first attempt.
            tokio::time::sleep(Duration::from_millis((7 * (13 - i)) % 40)).await;
            if i == 2 && !self.failed_once.swap(true, Ordering::SeqCst) {
                anyhow::bail!("transient");
            }
            Ok(page.url.clone().into_bytes())
        }
    }

    fn chapter_ref() -> ChapterRef {
        ChapterRef {
            source: alpha(),
            id: "c".into(),
            number: ch("1"),
            title: None,
            published: None,
        }
    }

    #[tokio::test]
    async fn fetch_pages_keeps_order() {
        let source = FakeSource {
            pages: 10,
            failed_once: AtomicBool::new(false),
        };
        let calls = Mutex::new(Vec::new());
        let pages = fetch_pages(&source, &chapter_ref(), |done, total| {
            calls.lock().unwrap().push((done, total))
        })
        .await
        .unwrap();
        let expected: Vec<Vec<u8>> = (0..10).map(|i| i.to_string().into_bytes()).collect();
        assert_eq!(pages, expected);
        let calls = calls.into_inner().unwrap();
        assert_eq!(calls, (1..=10).map(|d| (d, 10)).collect::<Vec<_>>());
        assert!(source.failed_once.load(Ordering::SeqCst));
    }

    #[test]
    fn chapters_read_back_in_every_format() {
        let dir = tempfile::tempdir().unwrap();
        let pages = vec![
            test_images::jpeg_rgb(),
            test_images::jpeg_gray(),
            test_images::png(),
        ];
        for fmt in [Format::Pdf, Format::Cbz, Format::Images] {
            let dest = chapter_path(dir.path(), "Some Title", ch("3"), fmt);
            write_chapter(&pages, fmt, &dest, &NOTHING).unwrap();
            let back = read_chapter(&dest).unwrap();
            assert_eq!(back.len(), 3, "{fmt:?}");
            assert_eq!(
                back[0], pages[0],
                "{fmt:?}: JPEGs come back as they went in"
            );
            assert_eq!(back[1], pages[1], "{fmt:?}");
            let third = image::load_from_memory(&back[2]).unwrap();
            let original = image::load_from_memory(&pages[2]).unwrap();
            assert_eq!(third.to_rgb8(), original.to_rgb8(), "{fmt:?}: same pixels");
            remove_path(&dest);
        }
    }

    #[test]
    fn an_open_chapter_reads_single_pages_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let pages = vec![test_images::jpeg_rgb(), test_images::png()];
        for fmt in [Format::Pdf, Format::Cbz, Format::Images] {
            let dest = chapter_path(dir.path(), "T", ch("1"), fmt);
            write_chapter(&pages, fmt, &dest, &NOTHING).unwrap();
            let mut chapter = Chapter::open(&dest).unwrap();
            assert_eq!(chapter.len(), 2, "{fmt:?}");
            assert!(chapter.page(2).is_err(), "{fmt:?}");
            assert_eq!(chapter.page(0).unwrap(), pages[0], "{fmt:?}");
        }
        let cbz = chapter_path(dir.path(), "T", ch("1"), Format::Cbz);
        assert_eq!(Chapter::open(&cbz).unwrap().page(1).unwrap(), pages[1]);
        // A folder's page is read from disk when asked for, not when the chapter opens.
        let folder = chapter_path(dir.path(), "T", ch("1"), Format::Images);
        let mut chapter = Chapter::open(&folder).unwrap();
        fs::write(folder.join("002.png"), test_images::jpeg_gray()).unwrap();
        assert_eq!(chapter.page(1).unwrap(), test_images::jpeg_gray());
    }

    #[test]
    fn downloaded_lists_each_chapter_once_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let page = vec![test_images::jpeg_rgb()];
        for (n, fmt) in [
            ("10", Format::Cbz),
            ("2", Format::Pdf),
            ("2", Format::Cbz),
            ("2.5", Format::Images),
        ] {
            write_chapter(
                &page,
                fmt,
                &chapter_path(dir.path(), "T", ch(n), fmt),
                &NOTHING,
            )
            .unwrap();
        }
        let series = series_dir(dir.path(), "T");
        fs::write(series.join("T - Ch 4.cbz.part"), b"half").unwrap();
        fs::write(series.join("notes.txt"), b"x").unwrap();
        let found: Vec<String> = downloaded(dir.path(), "T", Kind::Manga)
            .iter()
            .map(|(n, _)| n.to_string())
            .collect();
        assert_eq!(found, ["2", "2.5", "10"]);
        assert!(downloaded(dir.path(), "Nothing", Kind::Manga).is_empty());
    }

    #[test]
    fn names_sort_with_numbers_as_numbers() {
        let mut names = vec!["page10.jpg", "page2.jpg", "Page1.jpg", "cover.jpg"];
        names.sort_by_key(|n| natural(n));
        assert_eq!(names, ["cover.jpg", "Page1.jpg", "page2.jpg", "page10.jpg"]);
    }

    #[test]
    fn something_else_is_not_a_chapter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.txt");
        fs::write(&path, b"x").unwrap();
        assert!(read_chapter(&path).is_err());
    }

    /// What hon writes, hon's Local source reads.
    #[tokio::test]
    async fn a_downloaded_cbz_says_what_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let source = FakeSource {
            pages: 1,
            failed_once: AtomicBool::new(true),
        };
        let chapter = ChapterRef {
            number: ch("10.5"),
            title: Some("Rem & Ram".into()),
            ..chapter_ref()
        };
        let info = ComicInfo::of("Re:Zero", &chapter, &source);
        assert_eq!(info.language.as_deref(), Some("en"));
        let path = chapter_path(dir.path(), "Re:Zero", chapter.number, Format::Cbz);
        write_chapter(&[test_images::png()], Format::Cbz, &path, &info).unwrap();
        assert_eq!(ComicInfo::read(&path), Some(info));

        let local = crate::local::LocalSource::new(vec![dir.path().to_path_buf()]);
        let found = local.search("re zero").await.unwrap();
        assert_eq!(found[0].title, "Re:Zero");
        let chapters = local.chapters(&found[0]).await.unwrap();
        assert_eq!(chapters[0].number, chapter.number);
        assert_eq!(chapters[0].title, chapter.title);
        assert_eq!(local.pages(&chapters[0]).await.unwrap().len(), 1);
    }
}
