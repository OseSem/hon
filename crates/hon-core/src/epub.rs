//! Reading an EPUB: a zip of XHTML files, with one XML file listing them and another the
//! table of contents. A book's chapters are the entries of its contents.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, bail};
use regex::{Captures, Regex};
use roxmltree::{Document, Node, ParsingOptions};
use scraper::{ElementRef, Selector};
use zip::ZipArchive;

use crate::download::CHAPTER_META;
use crate::model::{ChapterNo, PageRef};
use crate::plugins::host::html;
use crate::plugins::runtime::display_text;
use crate::text::{ChapterText, Page, Styles, parse};

/// The most of one text file in the book hon reads, and of one chapter's files together.
const TEXT_CAP: u64 = 16 << 20;
const IMAGE_CAP: u64 = 64 << 20;

/// The URL of an image in a book starts with this, then its place in the zip and the book's
/// path.
const SCHEME: &str = "epub:";

/// The algorithms that only scramble embedded fonts, which hon doesn't use.
const FONT_SCRAMBLING: [&str; 2] = [
    "http://www.idpf.org/2008/embedding",
    "http://ns.adobe.com/pdf/enc#RC",
];

type Zip = ZipArchive<BufReader<File>>;

/// What an EPUB says about itself, and where its chapters are. The text stays in the file
/// until [`Book::text`] asks for it.
#[derive(Debug)]
pub struct Book {
    pub path: PathBuf,
    pub title: Option<String>,
    pub authors: Vec<String>,
    /// The series it says it belongs to, and its number there.
    pub series: Option<String>,
    pub volume: Option<ChapterNo>,
    /// Set in a file that's one chapter hon downloaded, not a whole book.
    pub chapter: Option<ChapterNo>,
    /// In reading order.
    pub chapters: Vec<BookChapter>,
    /// The text files in reading order, by their names in the zip.
    files: Vec<String>,
    cover: Option<String>,
    styles: Styles,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BookChapter {
    /// Its place in the contents, from 1. 0 is what comes before the first entry.
    pub number: u32,
    pub title: Option<String>,
    at: Place,
}

/// A spot in the book: a text file, and the element to start at when it isn't the file's top.
/// A file's top sorts before the places inside it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    file: usize,
    anchor: Option<String>,
}

impl Book {
    /// Reads the book's details and contents, not its text.
    pub fn open(path: &Path) -> anyhow::Result<Book> {
        let mut zip = open_zip(path)?;
        refuse_encrypted(&mut zip)?;
        let container = read_text(&mut zip, "META-INF/container.xml")
            .context("not an EPUB: it has no META-INF/container.xml")?;
        let opf_name = xml(&container)?
            .descendants()
            .find(|n| n.tag_name().name() == "rootfile")
            .and_then(|n| n.attribute("full-path"))
            .and_then(|p| resolve("", p))
            .context("the EPUB doesn't say where its contents are")?
            .0;
        let opf = read_text(&mut zip, &opf_name)?;
        let opf = xml(&opf)?;
        let package = Package::read(&opf, &opf_name)?;

        let mut styles = Styles::default();
        for item in &package.items {
            if item.media_type == "text/css"
                && let Ok(css) = read_text(&mut zip, &item.name)
            {
                styles.add_css(&css);
            }
        }
        // A broken table of contents isn't worth losing the book over.
        let toc = package.contents(&mut zip).unwrap_or_default();
        let (files, chapters) = chapters(package.spine, toc);
        if files.is_empty() {
            bail!("the EPUB has no text in it");
        }
        Ok(Book {
            path: path.to_path_buf(),
            title: package.title,
            authors: package.authors,
            series: package.series,
            volume: package.volume,
            chapter: package.chapter,
            chapters,
            files,
            cover: package.cover,
            styles,
        })
    }

    /// The text of the chapter numbered `number`. Its images' addresses are for [`fetch`].
    pub fn text(&self, number: u32) -> anyhow::Result<ChapterText> {
        let index = self
            .chapters
            .iter()
            .position(|c| c.number == number)
            .with_context(|| format!("the book has no chapter {number}"))?;
        let start = &self.chapters[index].at;
        let later = &self.chapters[index + 1..];
        let next = later.first().map(|c| &c.at);
        let last_file = match next {
            Some(Place { file, anchor: None }) if *file > start.file => file - 1,
            Some(place) => place.file,
            None => self.files.len() - 1,
        };

        let mut zip = open_zip(&self.path)?;
        let mut blocks = Vec::new();
        let mut size = 0;
        for file in start.file..=last_file {
            let html = read_text(&mut zip, &self.files[file])?;
            size += html.len() as u64;
            if size > TEXT_CAP {
                bail!("the chapter is over {} MiB", TEXT_CAP >> 20);
            }
            let mut page = self.page(&zip, &self.files[file], &html)?;
            let block = |place: &Place| {
                let anchor = place.anchor.as_ref()?;
                page.anchors.get(anchor).copied()
            };
            let from = match file == start.file {
                true => block(start).unwrap_or(0),
                false => 0,
            };
            // The first later entry that's found further on: one whose anchor is missing, or
            // that's out of order, would cut this chapter short.
            let to = later
                .iter()
                .map(|c| &c.at)
                .take_while(|at| at.file <= file)
                .filter(|at| at.file == file)
                .filter_map(block)
                .find(|&at| at > from || file > start.file)
                .unwrap_or(page.blocks.len());
            blocks.extend(page.blocks.drain(from.min(to)..to));
        }
        Ok(ChapterText { blocks })
    }

    fn page(&self, zip: &Zip, name: &str, xhtml: &str) -> anyhow::Result<Page> {
        let image = |src: &str| {
            let (image, _) = resolve(name, src)?;
            let index = find(zip, &image)?;
            Some(format!("{SCHEME}{index}:{}", self.path.display()))
        };
        parse(&as_html(xhtml), &self.styles, &image)
    }

    /// The cover image's bytes, if the book has one.
    pub fn cover(&self) -> anyhow::Result<Option<Vec<u8>>> {
        let Some(name) = &self.cover else {
            return Ok(None);
        };
        let mut zip = open_zip(&self.path)?;
        let index = find(&zip, name).with_context(|| format!("the EPUB has no {name}"))?;
        read(&mut zip, index, IMAGE_CAP).map(Some)
    }
}

/// Whether [`fetch`] is what gets this image.
pub fn holds(page: &PageRef) -> bool {
    page.url.starts_with(SCHEME)
}

/// The bytes of an image in a chapter [`Book::text`] returned.
pub fn fetch(page: &PageRef) -> anyhow::Result<Vec<u8>> {
    let (index, path) = page
        .url
        .strip_prefix(SCHEME)
        .and_then(|rest| rest.split_once(':'))
        .context("not an image in an EPUB")?;
    read(&mut open_zip(Path::new(path))?, index.parse()?, IMAGE_CAP)
}

fn open_zip(path: &Path) -> anyhow::Result<Zip> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    ZipArchive::new(BufReader::new(file)).context("not an EPUB, or a damaged one")
}

/// An entry's index by its name; names that differ only in case will do, since the systems
/// these books are made on don't care.
fn find(zip: &Zip, name: &str) -> Option<usize> {
    zip.index_for_name(name).or_else(|| {
        zip.file_names()
            .position(|n| n.is_ok_and(|n| n.eq_ignore_ascii_case(name)))
    })
}

fn read(zip: &mut Zip, index: usize, cap: u64) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    zip.by_index(index)?
        .take(cap + 1)
        .read_to_end(&mut bytes)
        .context("the EPUB is damaged")?;
    if bytes.len() as u64 > cap {
        bail!("a file in the EPUB is over {} MiB", cap >> 20);
    }
    Ok(bytes)
}

/// A text file: UTF-8, or UTF-16 with a byte order mark.
fn read_text(zip: &mut Zip, name: &str) -> anyhow::Result<String> {
    let index = find(zip, name).with_context(|| format!("the EPUB has no {name}"))?;
    let bytes = read(zip, index, TEXT_CAP)?;
    let utf16 = |from: fn([u8; 2]) -> u16| {
        let (units, _) = bytes[2..].as_chunks::<2>();
        let units: Vec<u16> = units.iter().map(|&u| from(u)).collect();
        String::from_utf16_lossy(&units)
    };
    Ok(match bytes[..] {
        [0xff, 0xfe, ..] => utf16(u16::from_le_bytes),
        [0xfe, 0xff, ..] => utf16(u16::from_be_bytes),
        _ => {
            let text = String::from_utf8_lossy(&bytes);
            text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
        }
    })
}

/// Old contents files name a DTD, which roxmltree refuses unless asked. It never fetches it,
/// and limits how far entities expand.
fn xml(text: &str) -> anyhow::Result<Document<'_>> {
    let options = ParsingOptions {
        allow_dtd: true,
        nodes_limit: 1_000_000,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text, options).context("the EPUB is damaged")
}

fn refuse_encrypted(zip: &mut Zip) -> anyhow::Result<()> {
    let Some(index) = find(zip, "META-INF/encryption.xml") else {
        return Ok(());
    };
    let bytes = read(zip, index, TEXT_CAP)?;
    let text = String::from_utf8_lossy(&bytes);
    let locked = xml(&text)?
        .descendants()
        .filter(|n| n.tag_name().name() == "EncryptionMethod")
        .filter(|n| {
            n.parent()
                .is_some_and(|p| p.tag_name().name() == "EncryptedData")
        })
        .any(|n| {
            n.attribute("Algorithm")
                .is_none_or(|a| !FONT_SCRAMBLING.contains(&a))
        });
    if locked {
        bail!("the EPUB is copy-protected (DRM), so hon can't read it");
    }
    Ok(())
}

/// The name in the zip that `href` in the file `from` points at, and its `#fragment`. `None`
/// for addresses outside the book.
fn resolve(from: &str, href: &str) -> Option<(String, Option<String>)> {
    let (path, fragment) = match href.split_once('#') {
        Some((path, fragment)) => (path, Some(percent_decode(fragment))),
        None => (href, None),
    };
    let fragment = fragment.filter(|f| !f.is_empty());
    if path.is_empty() {
        return Some((from.to_string(), fragment));
    }
    if path.contains(':') {
        return None;
    }
    let mut segments: Vec<&str> = match path.starts_with('/') {
        true => Vec::new(),
        false => from.split('/').collect(),
    };
    segments.pop();
    let path = percent_decode(path);
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    Some((segments.join("/"), fragment))
}

fn percent_decode(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s.as_bytes();
    while let [byte, after @ ..] = rest {
        let hex = after
            .get(..2)
            .filter(|_| *byte == b'%')
            .and_then(|h| std::str::from_utf8(h).ok())
            .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(*byte));
        rest = if hex.is_some() { &after[2..] } else { after };
    }
    String::from_utf8_lossy(&out).into_owned()
}

static SELF_CLOSED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<([A-Za-z][\w:-]*)((?:[^<>"'/]|/[^<>"']|"[^"]*"|'[^']*')*)/>"#)
        .expect("a valid regex")
});

/// XHTML as HTML reads it. HTML takes `<a id="x"/>` for a start tag, so everything after it
/// would be in the link, or after `<title/>` in the title; and `</br>` for one more break.
fn as_html(xhtml: &str) -> String {
    let expanded = SELF_CLOSED.replace_all(xhtml, |tag: &Captures| {
        let (name, attributes) = (&tag[1], &tag[2]);
        match name.to_ascii_lowercase().as_str() {
            "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta"
            | "source" | "track" | "wbr" => tag[0].to_string(),
            _ => format!("<{name}{attributes}></{name}>"),
        }
    });
    expanded.replace("</br>", "")
}

struct Item {
    id: String,
    /// Its name in the zip.
    name: String,
    media_type: String,
    properties: String,
}

/// What the package file (`.opf`) says.
#[derive(Default)]
struct Package {
    title: Option<String>,
    authors: Vec<String>,
    series: Option<String>,
    volume: Option<ChapterNo>,
    chapter: Option<ChapterNo>,
    cover: Option<String>,
    items: Vec<Item>,
    /// The text files' names in reading order, and whether each is part of it or only linked to.
    spine: Vec<(String, bool)>,
    /// The id of an EPUB 2 book's contents file.
    ncx: Option<String>,
}

/// An entry of the contents: its title and the file name and element it points at.
struct Entry {
    title: String,
    file: String,
    anchor: Option<String>,
}

impl Package {
    fn read(opf: &Document, opf_name: &str) -> anyhow::Result<Package> {
        let mut package = Package::default();
        let elements = |name: &'static str| {
            opf.descendants()
                .filter(move |n| n.is_element() && n.tag_name().name() == name)
        };
        let text = |n: Node| Some(display_text(&all_text(n))).filter(|t| !t.is_empty());
        package.title = elements("title").find_map(text);
        package.authors = elements("creator").filter_map(text).collect();

        let named = |name: &str| {
            elements("meta")
                .find(|n| n.attribute("name") == Some(name))
                .and_then(|n| n.attribute("content"))
        };
        let property = |name: &'static str| {
            elements("meta").filter(move |n| n.attribute("property") == Some(name))
        };
        if let Some(series) = named("calibre:series") {
            package.series = Some(display_text(series));
            package.volume = named("calibre:series_index").and_then(ChapterNo::parse);
        } else if let Some(collection) = property("belongs-to-collection").next() {
            package.series = text(collection);
            let refines = collection.attribute("id").map(|id| format!("#{id}"));
            package.volume = property("group-position")
                .find(|n| n.attribute("refines") == refines.as_deref())
                .and_then(text)
                .and_then(|t| ChapterNo::parse(&t));
        }
        package.series = package.series.filter(|s| !s.is_empty());
        package.chapter = named(CHAPTER_META).and_then(ChapterNo::parse_key);

        for item in elements("item") {
            let attribute = |name| item.attribute(name).unwrap_or_default().to_string();
            let Some((name, _)) = resolve(opf_name, &attribute("href")) else {
                continue;
            };
            package.items.push(Item {
                id: attribute("id"),
                name,
                media_type: attribute("media-type"),
                properties: attribute("properties"),
            });
        }
        let by_id = |id: &str| package.items.iter().find(|i| i.id == id);
        let is_image = |i: &&Item| i.media_type.starts_with("image/");
        package.cover = package
            .items
            .iter()
            .find(|i| has_word(&i.properties, "cover-image"))
            .or_else(|| by_id(named("cover")?).filter(is_image))
            .or_else(|| {
                package.items.iter().filter(is_image).find(|i| {
                    let file = i.name.rsplit('/').next().unwrap_or_default();
                    file.to_lowercase().contains("cover")
                })
            })
            .map(|i| i.name.clone());

        let ids: HashMap<&str, &Item> = package.items.iter().map(|i| (&*i.id, i)).collect();
        package.spine = elements("itemref")
            .filter_map(|n| {
                let item = ids.get(n.attribute("idref")?)?;
                // A few books list images among their pages.
                (!is_image(item)).then(|| (item.name.clone(), n.attribute("linear") != Some("no")))
            })
            .collect();
        package.ncx = elements("spine")
            .find_map(|n| n.attribute("toc"))
            .map(str::to_string);
        Ok(package)
    }

    /// The table of contents, from the EPUB 3 page when there is one with links in it, else
    /// from the EPUB 2 file.
    fn contents(&self, zip: &mut Zip) -> anyhow::Result<Vec<Entry>> {
        if let Some(nav) = self.items.iter().find(|i| has_word(&i.properties, "nav")) {
            let entries = nav_entries(&read_text(zip, &nav.name)?, &nav.name).unwrap_or_default();
            if !entries.is_empty() {
                return Ok(entries);
            }
        }
        let ncx = self
            .items
            .iter()
            .find(|i| Some(&i.id) == self.ncx.as_ref())
            .or_else(|| {
                self.items
                    .iter()
                    .find(|i| i.media_type == "application/x-dtbncx+xml")
            });
        let Some(ncx) = ncx else {
            return Ok(Vec::new());
        };
        let text = read_text(zip, &ncx.name)?;
        Ok(ncx_entries(&xml(&text)?, &ncx.name))
    }
}

fn has_word(list: &str, word: &str) -> bool {
    list.split_whitespace().any(|w| w == word)
}

fn all_text(n: Node) -> String {
    n.descendants()
        .filter(Node::is_text)
        .filter_map(|t| t.text())
        .collect()
}

static NAV: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("nav").expect("a valid selector"));
static LINK: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a[href]").expect("a valid selector"));

fn nav_entries(xhtml: &str, name: &str) -> Option<Vec<Entry>> {
    let page = html::parse(&as_html(xhtml), &AtomicBool::new(false)).ok()?;
    let is_toc = |nav: &ElementRef| {
        nav.value()
            .attrs()
            .any(|(k, v)| k == "epub:type" && has_word(v, "toc"))
    };
    let nav = page
        .select(&NAV)
        .find(is_toc)
        .or_else(|| page.select(&NAV).next())?;
    let entries = nav
        .select(&LINK)
        .filter_map(|link| {
            let (file, anchor) = resolve(name, link.value().attr("href")?)?;
            Some(Entry {
                title: display_text(&link.text().collect::<String>()),
                file,
                anchor,
            })
        })
        .collect();
    Some(entries)
}

fn ncx_entries(ncx: &Document, name: &str) -> Vec<Entry> {
    let child = |n: Node, name: &str| {
        n.children()
            .find(|c| c.tag_name().name() == name)
            .map(|c| c.id())
    };
    ncx.descendants()
        .filter(|n| n.tag_name().name() == "navPoint")
        .filter_map(|point| {
            let content = ncx.get_node(child(point, "content")?)?;
            let (file, anchor) = resolve(name, content.attribute("src")?)?;
            let title = child(point, "navLabel")
                .and_then(|id| ncx.get_node(id))
                .map(|label| display_text(&all_text(label)));
            Some(Entry {
                title: title.unwrap_or_default(),
                file,
                anchor,
            })
        })
        .collect()
}

/// The book's files in reading order, and its chapters: one per place the contents point at,
/// or one per file when they say next to nothing.
fn chapters(spine: Vec<(String, bool)>, toc: Vec<Entry>) -> (Vec<String>, Vec<BookChapter>) {
    // Pages outside the reading order (notes, adverts) count only when the contents list them.
    let files: Vec<String> = spine
        .into_iter()
        .filter(|(name, linear)| *linear || toc.iter().any(|e| e.file.eq_ignore_ascii_case(name)))
        .map(|(name, _)| name)
        .collect();
    let mut entries: Vec<(Place, String)> = toc
        .into_iter()
        .filter_map(|e| {
            let file = files.iter().position(|f| f.eq_ignore_ascii_case(&e.file))?;
            let place = Place {
                file,
                anchor: e.anchor,
            };
            Some((place, e.title))
        })
        .collect();
    if entries.len() < 2 && files.len() > 1 {
        let title = |file: usize| entries.iter().find(|(at, _)| at.file == file);
        let chapters = (0..files.len())
            .map(|file| BookChapter {
                number: file as u32 + 1,
                title: title(file)
                    .map(|(_, t)| t.clone())
                    .filter(|t| !t.is_empty()),
                at: Place { file, anchor: None },
            })
            .collect();
        return (files, chapters);
    }

    // By file, a file's top first. Places inside one keep the order the contents have.
    entries.sort_by_key(|(at, _)| (at.file, at.anchor.is_some()));
    let mut chapters: Vec<BookChapter> = Vec::new();
    match entries.first_mut() {
        Some((first, _)) if first.file > 0 => chapters.push(BookChapter {
            number: 0,
            title: Some("Front matter".to_string()),
            at: Place {
                file: 0,
                anchor: None,
            },
        }),
        // Whatever little comes before the first entry in its own file goes with it.
        Some((first, _)) => first.anchor = None,
        None if files.is_empty() => {}
        None => entries.push((
            Place {
                file: 0,
                anchor: None,
            },
            String::new(),
        )),
    }
    let mut number = 0;
    for (at, title) in entries {
        // "Part One" and "Chapter 1" often point at the same page.
        if let Some(same) = chapters.iter_mut().find(|c| c.number > 0 && c.at == at) {
            if !title.is_empty() && same.title.as_ref() != Some(&title) {
                same.title = Some(match same.title.take() {
                    Some(before) => format!("{before}: {title}"),
                    None => title,
                });
            }
            continue;
        }
        number += 1;
        chapters.push(BookChapter {
            number,
            title: Some(title).filter(|t| !t.is_empty()),
            at,
        });
    }
    (files, chapters)
}

/// EPUBs for tests, here and in other crates.
#[cfg(any(test, feature = "test-util"))]
pub mod test_books {
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    /// Writes an EPUB with these files, `(name, content)`, plus the one that says the package
    /// file is `OEBPS/content.opf`.
    pub fn write(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        let container: &[u8] = br#"<?xml version="1.0"?>
            <container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
            <rootfiles><rootfile full-path="OEBPS/content.opf"
              media-type="application/oebps-package+xml"/></rootfiles></container>"#;
        for (name, content) in [("META-INF/container.xml", container)].iter().chain(files) {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
    }

    /// Writes a volume with one page per `(title, body)` and all of them in its contents.
    pub fn write_volume(path: &Path, metadata: &str, pages: &[(&str, &str)]) {
        let (mut manifest, mut spine, mut nav) = (String::new(), String::new(), String::new());
        for (i, (title, _)) in pages.iter().enumerate() {
            manifest += &format!(
                r#"<item id="c{i}" href="c{i}.xhtml" media-type="application/xhtml+xml"/>"#
            );
            spine += &format!(r#"<itemref idref="c{i}"/>"#);
            nav += &format!(r#"<li><a href="c{i}.xhtml">{title}</a></li>"#);
        }
        let opf = format!(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
            <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">{metadata}</metadata>
            <manifest>{manifest}
            <item id="nav" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/>
            </manifest><spine>{spine}</spine></package>"#
        );
        let nav = format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
            <head><title/></head><body><nav epub:type="toc"><ol>{nav}</ol></nav></body></html>"#
        );
        let bodies: Vec<(String, &[u8])> = pages
            .iter()
            .enumerate()
            .map(|(i, (_, body))| (format!("OEBPS/c{i}.xhtml"), body.as_bytes()))
            .collect();
        let mut files: Vec<(&str, &[u8])> = vec![
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/nav.xhtml", nav.as_bytes()),
        ];
        files.extend(bodies.iter().map(|(name, body)| (name.as_str(), *body)));
        write(path, &files);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Block;

    fn opf(metadata: &str, manifest: &str, spine: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <package xmlns="http://www.idpf.org/2007/opf" version="2.0">
            <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">{metadata}</metadata>
            <manifest>{manifest}</manifest>{spine}</package>"#
        )
    }

    fn page_item(name: &str) -> String {
        format!(r#"<item id="{name}" href="{name}.xhtml" media-type="application/xhtml+xml"/>"#)
    }

    /// An EPUB 2 book of `pages`, `(name, body)`, whose contents are `points`, `(title, src)`.
    fn old_book(path: &Path, pages: &[(&str, &str)], points: &[(&str, &str)], extra: &str) {
        let manifest: String = pages.iter().map(|(n, _)| page_item(n)).collect();
        let refs: String = pages
            .iter()
            .map(|(n, _)| {
                let linear = if n.starts_with("aside") { "no" } else { "yes" };
                format!(r#"<itemref idref="{n}" linear="{linear}"/>"#)
            })
            .collect();
        let ncx_item = r#"<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>"#;
        let opf = opf(
            "<dc:title>Old</dc:title>",
            &format!("{manifest}{ncx_item}{extra}"),
            &format!(r#"<spine toc="ncx">{refs}</spine>"#),
        );
        let points: String = points
            .iter()
            .map(|(title, src)| {
                format!(
                    r#"<navPoint id="x"><navLabel><text>{title}</text></navLabel>
                    <content src="{src}"/></navPoint>"#
                )
            })
            .collect();
        let ncx = format!(
            r#"<!DOCTYPE ncx PUBLIC "-//NISO//DTD ncx 2005-1//EN"
              "http://www.daisy.org/z3986/2005/ncx-2005-1.dtd">
            <ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
            <head/><docTitle><text>Old</text></docTitle><navMap>{points}</navMap></ncx>"#
        );
        let names: Vec<String> = pages
            .iter()
            .map(|(n, _)| format!("OEBPS/{n}.xhtml"))
            .collect();
        let mut files: Vec<(&str, &[u8])> = vec![
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/toc.ncx", ncx.as_bytes()),
            ("OEBPS/images/a b.png", b"PNG"),
            (
                "OEBPS/style.css",
                b"@charset 'utf-8'; .it { font-style: italic }",
            ),
        ];
        files.extend(
            names
                .iter()
                .zip(pages)
                .map(|(name, (_, body))| (name.as_str(), body.as_bytes())),
        );
        test_books::write(path, &files);
    }

    fn listed(book: &Book) -> Vec<(u32, &str)> {
        book.chapters
            .iter()
            .map(|c| (c.number, c.title.as_deref().unwrap_or("-")))
            .collect()
    }

    fn lines(book: &Book, number: u32) -> Vec<String> {
        let text = book.text(number).unwrap();
        text.blocks.iter().map(Block::text).collect()
    }

    #[test]
    fn a_new_book_reads_by_its_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.epub");
        test_books::write_volume(
            &path,
            r##"<dc:title>Overlord, Vol. 3</dc:title><dc:creator>Kugane Maruyama</dc:creator>
            <meta property="belongs-to-collection" id="c1">Overlord</meta>
            <meta refines="#other" property="group-position">9</meta>
            <meta refines="#c1" property="group-position">3</meta>"##,
            &[("Prologue", "<p>One</p>"), ("Chapter&#160;1", "<p>Two</p>")],
        );
        let book = Book::open(&path).unwrap();
        assert_eq!(book.title.as_deref(), Some("Overlord, Vol. 3"));
        assert_eq!(book.authors, ["Kugane Maruyama"]);
        assert_eq!(book.series.as_deref(), Some("Overlord"));
        assert_eq!(book.volume, ChapterNo::parse("3"));
        assert_eq!(listed(&book).len(), 2);
        assert_eq!(listed(&book)[0], (1, "Prologue"));
        assert_eq!(lines(&book, 1), ["One"]);
        assert_eq!(lines(&book, 2), ["Two"]);
        assert!(book.text(3).is_err());
        assert_eq!(book.cover().unwrap(), None);
    }

    #[test]
    fn an_old_book_splits_files_at_the_places_its_contents_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.epub");
        old_book(
            &path,
            &[
                ("cover", "<p>Copyright</p>"),
                ("aside-ad", "<p>Buy more</p>"),
                (
                    "one",
                    "<html><head><title/></head><body><h1>Part One</h1><p>a</p>\
                     <a id='c2'/><h2>Two</h2><p>b<br></br>c</p></body></html>",
                ),
                ("more", "<p>still two</p>"),
                ("three", "<p>end of two</p><h2 id='c3'>Three</h2><p>d</p>"),
            ],
            &[
                ("Part One", "one.xhtml"),
                ("Chapter 1", "one.xhtml"),
                ("Chapter 2", "one.xhtml#c2"),
                ("Chapter 3", "three.xhtml#c3"),
                ("Gone", "missing.xhtml"),
            ],
            "",
        );
        let book = Book::open(&path).unwrap();
        assert_eq!(
            listed(&book),
            [
                (0, "Front matter"),
                (1, "Part One: Chapter 1"),
                (2, "Chapter 2"),
                (3, "Chapter 3"),
            ]
        );
        assert_eq!(lines(&book, 0), ["Copyright"]);
        assert_eq!(lines(&book, 1), ["Part One", "a"]);
        assert_eq!(lines(&book, 2), ["Two", "b\nc", "still two", "end of two"]);
        assert_eq!(lines(&book, 3), ["Three", "d"]);
    }

    #[test]
    fn missing_anchors_lose_no_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.epub");
        old_book(
            &path,
            &[
                ("one", "<p>a</p><p id='b'>b</p><p>c</p>"),
                ("two", "<p>d</p>"),
            ],
            &[
                ("A", "one.xhtml#gone"),
                ("X", "one.xhtml#gone-too"),
                ("B", "one.xhtml#b"),
                ("D", "two.xhtml#nope"),
            ],
            "",
        );
        let book = Book::open(&path).unwrap();
        assert_eq!(lines(&book, 1), ["a"]);
        assert_eq!(
            lines(&book, 2),
            ["a"],
            "X starts at the top for want of better"
        );
        assert_eq!(
            lines(&book, 3),
            ["b", "c", "d"],
            "nobody knows where D starts"
        );
        assert_eq!(lines(&book, 4), ["d"]);
    }

    #[test]
    fn a_book_without_contents_has_a_chapter_per_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.epub");
        let pages = [("one", "<p>a</p>"), ("two", "<p>b</p>"), ("aside", "x")];
        old_book(&path, &pages, &[("Start", "two.xhtml")], "");
        let book = Book::open(&path).unwrap();
        assert_eq!(listed(&book), [(1, "-"), (2, "Start")]);
        assert_eq!(lines(&book, 2), ["b"]);

        old_book(&path, &pages[..1], &[], "");
        let book = Book::open(&path).unwrap();
        assert_eq!(listed(&book), [(1, "-")]);
        assert_eq!(lines(&book, 1), ["a"]);
    }

    #[test]
    fn images_styles_and_the_cover_come_from_the_book() {
        let dir = tempfile::tempdir().unwrap();
        // A colon in the path must survive the image's address. Windows allows none in a file
        // name, but has one after the drive letter.
        let name = if cfg!(windows) {
            "b c.epub"
        } else {
            "b: c.epub"
        };
        let path = dir.path().join(name);
        old_book(
            &path,
            &[(
                "one",
                "<p><span class='it'>Hm</span></p><img src='Images/a%20b.png' alt='Map'/>\
                 <img src='https://x.test/spy.png'/><img src='gone.png'/>",
            )],
            &[],
            r#"<item id="css" href="style.css" media-type="text/css"/>
            <item id="my-cover" href="images/a%20b.png" media-type="image/png"/>"#,
        );
        let book = Book::open(&path).unwrap();
        let text = book.text(1).unwrap();
        let [Block::Paragraph { spans, .. }, Block::Image { page, alt }] = &text.blocks[..] else {
            panic!("{text:?}");
        };
        assert!(spans[0].italic);
        assert_eq!(alt, "Map");
        assert_eq!(fetch(page).unwrap(), b"PNG");
        assert!(book.cover.is_none(), "a file named `a b` isn't a cover");
        assert!(
            fetch(&PageRef {
                url: "https://x.test/1.png".into()
            })
            .is_err()
        );
    }

    #[test]
    fn the_cover_is_found_the_ways_books_name_it() {
        let image = r#"<item id="i1" href="images/a%20b.png" media-type="image/png""#;
        for (metadata, manifest) in [
            ("", format!("{image} properties=\"cover-image\"/>")),
            (r#"<meta name="cover" content="i1"/>"#, format!("{image}/>")),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("b.epub");
            let spine = r#"<spine><itemref idref="one"/></spine>"#;
            let opf = opf(metadata, &format!("{}{manifest}", page_item("one")), spine);
            test_books::write(
                &path,
                &[
                    ("OEBPS/content.opf", opf.as_bytes()),
                    ("OEBPS/one.xhtml", b"\xff\xfe<\0p\0>\0h\0i\0"),
                    ("OEBPS/images/a b.png", b"PNG"),
                ],
            );
            let book = Book::open(&path).unwrap();
            assert_eq!(book.cover().unwrap().as_deref(), Some(&b"PNG"[..]));
            assert_eq!(lines(&book, 1), ["hi"], "UTF-16");
        }
    }

    #[test]
    fn protected_and_damaged_files_say_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.epub");
        let encryption = |algorithm: &str| {
            format!(
                r#"<encryption xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData>
                <enc:EncryptionMethod Algorithm="{algorithm}"/></enc:EncryptedData></encryption>"#
            )
        };
        let opf = opf(
            "",
            &page_item("one"),
            r#"<spine><itemref idref="one"/></spine>"#,
        );
        let open = |algorithm: &str| {
            let encryption = encryption(algorithm);
            test_books::write(
                &path,
                &[
                    ("META-INF/encryption.xml", encryption.as_bytes()),
                    ("OEBPS/content.opf", opf.as_bytes()),
                    ("OEBPS/one.xhtml", b"<p>a</p>"),
                ],
            );
            Book::open(&path)
        };
        assert!(open("http://www.idpf.org/2008/embedding").is_ok());
        let err = open("http://www.w3.org/2001/04/xmlenc#aes256-cbc").unwrap_err();
        assert!(err.to_string().contains("copy-protected"), "{err}");

        std::fs::write(&path, "not a zip").unwrap();
        let err = Book::open(&path).unwrap_err().to_string();
        assert!(err.contains("not an EPUB"), "{err}");
        test_books::write(&path, &[("OEBPS/content.opf", b"<package/>")]);
        let err = Book::open(&path).unwrap_err().to_string();
        assert!(err.contains("no text"), "{err}");
    }

    #[test]
    fn addresses_resolve_inside_the_book() {
        let to = |from: &str, href: &str| resolve(from, href);
        let place =
            |name: &str, anchor: Option<&str>| Some((name.to_string(), anchor.map(str::to_string)));
        assert_eq!(
            to("a/b/c.x", "../d%20e.x#f%C3%A9"),
            place("a/d e.x", Some("fé"))
        );
        assert_eq!(to("a/c.x", "#g"), place("a/c.x", Some("g")));
        assert_eq!(to("a/c.x", "/d.x#"), place("d.x", None));
        assert_eq!(to("c.x", "../../100%.x"), place("100%.x", None));
        assert_eq!(to("a/c.x", "http://x.test/d.x"), None);
        assert_eq!(to("a/c.x", "data:image/png;base64,AA"), None);
    }

    #[test]
    fn self_closed_tags_are_closed_for_html() {
        assert_eq!(
            as_html(r#"<title/><a id="x" href="a/b>c"/>t<br/><img src='a'/><p class="q" />"#),
            r#"<title></title><a id="x" href="a/b>c"></a>t<br/><img src='a'/><p class="q" ></p>"#
        );
    }
}
