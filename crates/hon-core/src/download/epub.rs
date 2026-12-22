//! Writing novels as EPUBs: one chapter as a download, or many as a book for an e-reader.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, ensure};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::{RETRY_DELAY, part_path, remove_path};
use crate::model::{ChapterNo, ChapterRef, PageRef};
use crate::novels::chapter_name;
use crate::sources::Source;
use crate::text::{Align, Block, ChapterText, Span};

/// Marks a file that's one downloaded chapter rather than a volume, and says which.
pub(crate) const CHAPTER_META: &str = "hon:chapter";

/// A chapter's text with the images in it, by their address. One that couldn't be fetched is
/// missing: a dead link in a site's chapter isn't worth going without its text.
struct Fetched {
    text: ChapterText,
    images: HashMap<String, Vec<u8>>,
}

async fn fetch(
    source: &dyn Source,
    ch: &ChapterRef,
    on_progress: impl Fn(usize, usize),
) -> anyhow::Result<Fetched> {
    let text = source.text(ch).await;
    let text = text.with_context(|| format!("getting the text of chapter {}", ch.number))?;
    let pages: Vec<PageRef> = text
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Image { page, .. } => Some(page.clone()),
            _ => None,
        })
        .collect();
    let total = pages.len() + 1;
    on_progress(1, total);
    let mut images = HashMap::new();
    for (i, page) in pages.into_iter().enumerate() {
        if let Entry::Vacant(slot) = images.entry(page.url.clone()) {
            let mut bytes = source.fetch_page(&page).await;
            if bytes.is_err() {
                tokio::time::sleep(RETRY_DELAY).await;
                bytes = source.fetch_page(&page).await;
            }
            if let Ok(bytes) = bytes {
                slot.insert(bytes);
            }
        }
        on_progress(i + 2, total);
    }
    Ok(Fetched { text, images })
}

/// Downloads chapter `ch` of the novel `series` into `dest`. `on_progress(done, total)` counts
/// the text and each image.
pub(super) async fn download(
    source: &dyn Source,
    series: &str,
    ch: &ChapterRef,
    dest: &Path,
    on_progress: impl Fn(usize, usize),
) -> anyhow::Result<()> {
    let fetched = fetch(source, ch, on_progress).await?;
    ensure!(!fetched.text.blocks.is_empty(), "the chapter has no text");
    let name = chapter_name(ch.number, ch.title.as_deref(), ch.source.slug());
    let about = About {
        title: format!("{series} - {name}"),
        series,
        volume: None,
        chapter: Some(ch.number),
    };
    replace(dest, |part| {
        let mut book = Writer::create(part)?;
        book.chapter(&name, &fetched, false)?;
        book.finish(&about)
    })
}

/// Joins `chapters` of the novel `series` into one EPUB at `dest`, each read from the source
/// it's paired with. `on_progress(done, total)` counts chapters.
pub async fn export(
    series: &str,
    chapters: &[(Arc<dyn Source>, ChapterRef)],
    cover: Option<&[u8]>,
    dest: &Path,
    on_progress: impl Fn(usize, usize),
) -> anyhow::Result<()> {
    ensure!(!chapters.is_empty(), "there are no chapters to export");
    let part = part_path(dest);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    // Also when it's stopped halfway, as this future is dropped.
    let _unfinished = Unfinished(&part);
    let written = async {
        let mut book = Writer::create(&part)?;
        if let Some(cover) = cover {
            book.cover(cover)?;
        }
        for (i, (source, ch)) in chapters.iter().enumerate() {
            let fetched = fetch(source.as_ref(), ch, |_, _| {}).await?;
            let name = chapter_name(ch.number, ch.title.as_deref(), ch.source.slug());
            book.chapter(&name, &fetched, true)?;
            on_progress(i + 1, chapters.len());
        }
        let numbers: Vec<ChapterNo> = chapters.iter().map(|(_, c)| c.number).collect();
        book.finish(&About {
            title: book_title(series, &numbers),
            series,
            volume: only_volume(&numbers),
            chapter: None,
        })?;
        fs::rename(&part, dest).with_context(|| format!("moving into {}", dest.display()))
    }
    .await;
    written.with_context(|| format!("writing {}", dest.display()))
}

/// Deletes the file, unless it was moved to where it belongs.
struct Unfinished<'a>(&'a Path);

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        remove_path(self.0);
    }
}

/// What a book of these chapters is called: `Overlord, Vol. 3`, `Overlord, Ch. 1-50`.
pub fn book_title(series: &str, chapters: &[ChapterNo]) -> String {
    let (Some(first), Some(last)) = (chapters.iter().min(), chapters.iter().max()) else {
        return series.to_string();
    };
    let range = |a: f64, b: f64| match a == b {
        true => a.to_string(),
        false => format!("{a}-{b}"),
    };
    match (first.volume(), last.volume()) {
        (Some(a), Some(b)) => format!("{series}, Vol. {}", range(a, b)),
        (None, None) => format!("{series}, Ch. {}", range(first.value(), last.value())),
        // Volumes and the chapters after them have no one range.
        _ => series.to_string(),
    }
}

/// The volume all of `chapters` are in.
fn only_volume(chapters: &[ChapterNo]) -> Option<f64> {
    let volume = chapters.first()?.volume()?;
    chapters
        .iter()
        .all(|c| c.volume() == Some(volume))
        .then_some(volume)
}

/// Writes `dest` through a `.part` file, so a failed write leaves nothing behind.
fn replace(dest: &Path, write: impl FnOnce(&Path) -> anyhow::Result<()>) -> anyhow::Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let part = part_path(dest);
    let written = write(&part).and_then(|()| {
        fs::rename(&part, dest).with_context(|| format!("moving into {}", dest.display()))
    });
    if written.is_err() {
        remove_path(&part);
    }
    written.with_context(|| format!("writing {}", dest.display()))
}

struct About<'a> {
    title: String,
    series: &'a str,
    volume: Option<f64>,
    /// Set when the file is a single downloaded chapter.
    chapter: Option<ChapterNo>,
}

struct Writer {
    zip: ZipWriter<BufWriter<File>>,
    /// Each chapter's title; its file is `c<index>.xhtml`.
    chapters: Vec<String>,
    /// The images' file names and media types.
    images: Vec<(String, &'static str)>,
    cover: Option<String>,
}

const STORED: CompressionMethod = CompressionMethod::Stored;
const DEFLATED: CompressionMethod = CompressionMethod::Deflated;

impl Writer {
    fn create(path: &Path) -> anyhow::Result<Writer> {
        let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
        let mut writer = Writer {
            zip: ZipWriter::new(BufWriter::new(file)),
            chapters: Vec::new(),
            images: Vec::new(),
            cover: None,
        };
        // The format wants this one first, and uncompressed.
        writer.file("mimetype", STORED, b"application/epub+zip")?;
        writer.file(
            "META-INF/container.xml",
            DEFLATED,
            br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
        )?;
        Ok(writer)
    }

    fn file(&mut self, name: &str, method: CompressionMethod, bytes: &[u8]) -> anyhow::Result<()> {
        let options = SimpleFileOptions::default().compression_method(method);
        self.zip.start_file(name, options)?;
        Ok(self.zip.write_all(bytes)?)
    }

    /// Adds an image and returns its name; `None` for one readers can't show.
    fn image(&mut self, stem: &str, bytes: &[u8]) -> anyhow::Result<Option<String>> {
        use image::ImageFormat::{Gif, Jpeg, Png, WebP};
        let (ext, media_type) = match image::guess_format(bytes) {
            Ok(Jpeg) => ("jpg", "image/jpeg"),
            Ok(Png) => ("png", "image/png"),
            Ok(Gif) => ("gif", "image/gif"),
            Ok(WebP) => ("webp", "image/webp"),
            _ => return Ok(None),
        };
        let name = format!("images/{stem}.{ext}");
        self.file(&format!("OEBPS/{name}"), STORED, bytes)?;
        self.images.push((name.clone(), media_type));
        Ok(Some(name))
    }

    fn cover(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
        self.cover = self.image("cover", bytes)?;
        Ok(())
    }

    /// Adds a chapter. With `heading`, its title goes above the text when the text doesn't
    /// start with one.
    fn chapter(&mut self, title: &str, chapter: &Fetched, heading: bool) -> anyhow::Result<()> {
        let index = self.chapters.len();
        let mut names: HashMap<&str, String> = HashMap::new();
        for (i, (url, bytes)) in chapter.images.iter().enumerate() {
            if let Some(name) = self.image(&format!("c{index}-{i}"), bytes)? {
                names.insert(url, name);
            }
        }
        let mut body = String::new();
        if heading && !matches!(chapter.text.blocks.first(), Some(Block::Heading { .. })) {
            writeln!(body, "<h2>{}</h2>", escape(title))?;
        }
        for block in &chapter.text.blocks {
            write_block(&mut body, block, &names)?;
        }
        let page = xhtml(title, "", &body);
        self.file(&format!("OEBPS/c{index}.xhtml"), DEFLATED, page.as_bytes())?;
        self.chapters.push(title.to_string());
        Ok(())
    }

    fn finish(mut self, about: &About) -> anyhow::Result<()> {
        let mut entries = String::new();
        let (mut manifest, mut spine) = (String::new(), String::new());
        for (i, title) in self.chapters.iter().enumerate() {
            let title = escape(title);
            writeln!(entries, r#"<li><a href="c{i}.xhtml">{title}</a></li>"#)?;
            writeln!(
                manifest,
                r#"<item id="c{i}" href="c{i}.xhtml" media-type="application/xhtml+xml"/>"#
            )?;
            writeln!(spine, r#"<itemref idref="c{i}"/>"#)?;
        }
        for (i, (name, media_type)) in self.images.iter().enumerate() {
            let cover = match self.cover.as_ref() == Some(name) {
                true => r#" properties="cover-image""#,
                false => "",
            };
            writeln!(
                manifest,
                r#"<item id="i{i}" href="{name}" media-type="{media_type}"{cover}/>"#
            )?;
        }
        let nav = format!("<nav epub:type=\"toc\"><ol>\n{entries}</ol></nav>");
        let epub = r#" xmlns:epub="http://www.idpf.org/2007/ops""#;
        let nav = xhtml("Contents", epub, &nav);
        self.file("OEBPS/nav.xhtml", DEFLATED, nav.as_bytes())?;

        let title = escape(&about.title);
        let series = escape(about.series);
        let mut meta = format!(r#"<meta name="calibre:series" content="{series}"/>"#);
        if let Some(volume) = about.volume {
            write!(
                meta,
                r#"<meta name="calibre:series_index" content="{volume}"/>"#
            )?;
        }
        if let Some(chapter) = about.chapter {
            write!(meta, r#"<meta name="{CHAPTER_META}" content="{chapter}"/>"#)?;
        }
        let now = jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ");
        let opf = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
<dc:identifier id="id">hon:{title}</dc:identifier>
<dc:title>{title}</dc:title>
<dc:language>en</dc:language>
<meta property="dcterms:modified">{now}</meta>
{meta}
</metadata>
<manifest>
<item id="nav" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/>
{manifest}</manifest>
<spine>
{spine}</spine>
</package>"#
        );
        self.file("OEBPS/content.opf", DEFLATED, opf.as_bytes())?;
        self.zip.finish()?.flush()?;
        Ok(())
    }
}

fn xhtml(title: &str, attributes: &str, body: &str) -> String {
    let title = escape(title);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml"{attributes}>
<head><title>{title}</title></head>
<body>
{body}</body>
</html>"#
    )
}

fn write_block(
    out: &mut String,
    block: &Block,
    images: &HashMap<&str, String>,
) -> std::fmt::Result {
    match block {
        Block::Heading { level, spans } => {
            writeln!(out, "<h{level}>{}</h{level}>", inline(spans))
        }
        Block::Paragraph {
            spans,
            align,
            quote,
        } => {
            let style = match align {
                Align::Start => "",
                Align::Center => r#" style="text-align:center""#,
                Align::End => r#" style="text-align:right""#,
            };
            let text = format!("<p{style}>{}</p>", inline(spans));
            match quote {
                true => writeln!(out, "<blockquote>{text}</blockquote>"),
                false => writeln!(out, "{text}"),
            }
        }
        Block::Image { page, alt } => match images.get(page.url.as_str()) {
            Some(name) => writeln!(out, r#"<img src="{name}" alt="{}"/>"#, escape(alt)),
            None => Ok(()),
        },
        Block::Rule => writeln!(out, "<hr/>"),
    }
}

fn inline(spans: &[Span]) -> String {
    let mut out = String::new();
    for span in spans {
        let mut text = escape(&span.text).replace('\n', "<br/>");
        if span.italic {
            text = format!("<i>{text}</i>");
        }
        if span.bold {
            text = format!("<b>{text}</b>");
        }
        out += &text;
    }
    out
}

/// Text as XML takes it, in an element or a quoted attribute. XML has no way to write most
/// control characters, so those go.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\n' | '\t' => out.push(c),
            '\u{fffe}' | '\u{ffff}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::test_images;
    use crate::epub::{self, Book};
    use crate::model::test_ids::alpha;
    use crate::model::{Kind, MangaRef, SourceId};

    struct Site;

    const HTML: &str = "<h1>A &amp; B</h1><p>One <i>two</i> <b><i>three</i></b><br>four</p>\
        <blockquote><p>Said &lt;she&gt; \"hi\"</p></blockquote><hr>\
        <p style='text-align:center'>mid</p><p style='text-align:right'>end</p>\
        <img src='https://x.test/a.png' alt='A \"map\"'><img src='https://x.test/gone.png'>\
        <p>After</p>";

    #[async_trait::async_trait]
    impl Source for Site {
        fn id(&self) -> SourceId {
            alpha()
        }
        fn kind(&self) -> Kind {
            Kind::Novel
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
            ChapterText::from_html(HTML)
        }
        async fn fetch_page(&self, page: &PageRef) -> anyhow::Result<Vec<u8>> {
            ensure!(page.url.ends_with("a.png"), "404");
            Ok(test_images::png())
        }
    }

    fn chapter(number: &str, title: Option<&str>) -> ChapterRef {
        ChapterRef {
            source: alpha(),
            id: number.into(),
            number: ChapterNo::parse_key(number).unwrap(),
            title: title.map(str::to_string),
            published: None,
        }
    }

    #[tokio::test]
    async fn a_downloaded_chapter_reads_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("Overlord/x.epub");
        let ch = chapter("3:7", Some("Tea & \"cake\""));
        let progress = std::sync::Mutex::new(Vec::new());
        download(&Site, "Over<lord>", &ch, &dest, |done, total| {
            progress.lock().unwrap().push((done, total));
        })
        .await
        .unwrap();
        assert_eq!(*progress.lock().unwrap(), [(1, 3), (2, 3), (3, 3)]);
        assert!(!part_path(&dest).exists());

        let book = Book::open(&dest).unwrap();
        assert_eq!(book.series.as_deref(), Some("Over<lord>"));
        assert_eq!(book.chapter, Some(ch.number));
        assert_eq!(book.chapters.len(), 1);
        assert_eq!(book.chapters[0].title.as_deref(), Some("Tea & \"cake\""));

        let mut before = ChapterText::from_html(HTML).unwrap().blocks;
        let mut after = book.text(1).unwrap().blocks;
        let image = |blocks: &[Block]| {
            let is_image = |b: &Block| matches!(b, Block::Image { .. });
            blocks.iter().position(is_image).unwrap()
        };
        let (a, b) = (image(&before), image(&after));
        assert_eq!(a, b);
        // The one that couldn't be fetched isn't there.
        before.remove(a + 1);
        let Block::Image { page, alt } = after.remove(b) else {
            unreachable!();
        };
        before.remove(a);
        assert_eq!(alt, "A \"map\"");
        assert_eq!(epub::fetch(&page).unwrap(), test_images::png());
        assert_eq!(after, before);
    }

    #[tokio::test]
    async fn chapters_join_into_one_book() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.epub");
        let site: Arc<dyn Source> = Arc::new(Site);
        let chapters =
            [chapter("3:1", Some("Prologue")), chapter("3:2", None)].map(|c| (site.clone(), c));
        let cover = test_images::jpeg_rgb();
        export("Overlord", &chapters, Some(&cover), &dest, |_, _| {})
            .await
            .unwrap();
        let book = Book::open(&dest).unwrap();
        assert_eq!(book.title.as_deref(), Some("Overlord, Vol. 3"));
        assert_eq!(book.volume, ChapterNo::parse("3"));
        assert_eq!(book.chapter, None);
        assert_eq!(book.cover().unwrap(), Some(cover));
        let titles: Vec<_> = book.chapters.iter().map(|c| c.title.clone()).collect();
        assert_eq!(titles, [Some("Prologue".into()), Some("Chapter 2".into())]);
        assert!(book.text(2).unwrap().words() > 5);
    }

    #[test]
    fn a_book_is_named_after_what_is_in_it() {
        let title = |numbers: &[&str]| {
            let parse = |n: &&str| ChapterNo::parse_key(n).unwrap();
            book_title("X", &numbers.iter().map(parse).collect::<Vec<_>>())
        };
        assert_eq!(title(&["1", "50"]), "X, Ch. 1-50");
        assert_eq!(title(&["7"]), "X, Ch. 7");
        assert_eq!(title(&["1:2", "3:4"]), "X, Vol. 1-3");
        assert_eq!(title(&["1:2", "120"]), "X");
        assert_eq!(title(&[]), "X");
    }
}
