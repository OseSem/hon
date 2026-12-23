//! `ComicInfo.xml`, the metadata file comic readers and servers look for in a comic archive.
//! The schema: <https://anansi-project.github.io/docs/comicinfo/documentation>.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use zip::ZipArchive;

use crate::model::{ChapterNo, ChapterRef};
use crate::sources::Source;

/// A longer file is ignored; real ones, which may list every page, are a few kilobytes.
const MAX_BYTES: usize = 1 << 20;
/// Room for thousands of pages, but not for a megabyte of empty elements.
const MAX_NODES: u32 = 50_000;
/// Longer fields are cut here, so a library of them stays small in memory.
const MAX_TEXT: usize = 300;

pub const FILE_NAME: &str = "ComicInfo.xml";

/// What hon knows of a chapter and ComicInfo has a field for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComicInfo {
    pub series: Option<String>,
    pub number: Option<ChapterNo>,
    pub title: Option<String>,
    /// A BCP 47 language tag.
    pub language: Option<String>,
}

/// For a chapter nothing is known about: its archive gets no ComicInfo.xml.
pub const NOTHING: ComicInfo = ComicInfo {
    series: None,
    number: None,
    title: None,
    language: None,
};

impl ComicInfo {
    /// Chapter `ch` of the series titled `series`, as downloaded from `source`. Whether it
    /// reads right to left isn't something a source tells, so nothing here claims it.
    pub fn of(series: &str, ch: &ChapterRef, source: &dyn Source) -> ComicInfo {
        ComicInfo {
            series: Some(series.to_string()),
            number: Some(ch.number),
            title: ch.title.clone(),
            language: source.language().map(str::to_string),
        }
    }

    /// The file's contents, fields in the schema's order and the unknown ones left out.
    pub fn to_xml(&self) -> String {
        let number = self.number.map(|n| n.to_string());
        let fields = [
            ("Title", self.title.as_deref()),
            ("Series", self.series.as_deref()),
            ("Number", number.as_deref()),
            ("LanguageISO", self.language.as_deref()),
        ];
        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ComicInfo>\n");
        for (tag, text) in fields {
            if let Some(text) = text.and_then(clean) {
                let text = text
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                xml += &format!("  <{tag}>{text}</{tag}>\n");
            }
        }
        xml + "</ComicInfo>\n"
    }

    /// `None` when `xml` is malformed or isn't a ComicInfo file. A field that makes no sense
    /// is as good as missing.
    pub fn parse(xml: &str) -> Option<ComicInfo> {
        // A DTD is refused, so entities can't blow the file up.
        let options = roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_NODES,
            ..Default::default()
        };
        let doc = roxmltree::Document::parse_with_options(xml, options).ok()?;
        let root = doc.root_element();
        if root.tag_name().name() != "ComicInfo" {
            return None;
        }
        let field = |tag: &str| {
            let node = root.children().find(|n| n.tag_name().name() == tag)?;
            clean(node.text()?)
        };
        Some(ComicInfo {
            series: field("Series"),
            number: field("Number").and_then(|n| ChapterNo::parse(&n)),
            title: field("Title"),
            language: field("LanguageISO"),
        })
    }

    /// What the zip archive or folder of images at `chapter` says about itself. `None` when
    /// it says nothing, or nothing hon can read. Other archives aren't looked into: bsdtar
    /// would have to run for each, and unpack much of it.
    pub fn read(chapter: &Path) -> Option<ComicInfo> {
        if chapter.is_dir() {
            let file = chapter.join(FILE_NAME);
            return file.is_file().then(|| read_xml(File::open(file).ok()?))?;
        }
        let ext = chapter.extension()?.to_str()?;
        if !["cbz", "zip"].iter().any(|e| ext.eq_ignore_ascii_case(e)) {
            return None;
        }
        let mut zip = ZipArchive::new(BufReader::new(File::open(chapter).ok()?)).ok()?;
        // At the top by rights, but some tools zip the chapter's folder itself.
        let name = zip
            .file_names()
            .flatten()
            .filter(|name| {
                let file = name.rsplit('/').next().unwrap_or_default();
                file.eq_ignore_ascii_case(FILE_NAME)
            })
            .min_by_key(|name| name.matches('/').count())?
            .into_owned();
        read_xml(zip.by_name(&name).ok()?)
    }
}

fn read_xml(file: impl Read) -> Option<ComicInfo> {
    let mut bytes = Vec::new();
    // Reading stops there whatever size an archive claims for it.
    let read = file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes);
    if read.ok()? > MAX_BYTES {
        return None;
    }
    ComicInfo::parse(std::str::from_utf8(&bytes).ok()?)
}

/// `text` on one line, without characters XML or a terminal can't take; `None` when nothing
/// is left.
fn clean(text: &str) -> Option<String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let kept: String = line
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}'))
        .take(MAX_TEXT)
        .collect();
    (!kept.is_empty()).then_some(kept)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;

    fn info(series: &str, number: &str, title: Option<&str>) -> ComicInfo {
        ComicInfo {
            series: Some(series.into()),
            number: ChapterNo::parse(number),
            title: title.map(Into::into),
            language: Some("en".into()),
        }
    }

    /// A zip holding `entries`, deflated.
    fn archive(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, bytes) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn xml_has_the_known_fields_in_schema_order() {
        assert_eq!(
            info("Re:Zero", "10.5", Some("Rem & <Ram>")).to_xml(),
            r#"<?xml version="1.0" encoding="utf-8"?>
<ComicInfo>
  <Title>Rem &amp; &lt;Ram&gt;</Title>
  <Series>Re:Zero</Series>
  <Number>10.5</Number>
  <LanguageISO>en</LanguageISO>
</ComicInfo>
"#
        );
        let bare = ComicInfo {
            title: Some("  ".into()),
            language: None,
            ..info("A", "3", None)
        };
        let xml = bare.to_xml();
        assert!(
            !xml.contains("Title") && !xml.contains("LanguageISO"),
            "{xml}"
        );
    }

    #[test]
    fn xml_reads_back() {
        for info in [
            info("Re:Zero & Co", "10.5", Some("\"Ōkami\" <1> ]]> 'x'")),
            info("A", "112", None),
            ComicInfo::default(),
        ] {
            assert_eq!(ComicInfo::parse(&info.to_xml()), Some(info));
        }
    }

    #[test]
    fn characters_xml_forbids_are_left_out() {
        let xml = info("A\u{1b}[31m\u{0}\u{ffff}B\nC", "1", None).to_xml();
        let read = ComicInfo::parse(&xml).expect("valid XML");
        assert_eq!(read.series.as_deref(), Some("A[31mB C"));
    }

    #[test]
    fn other_tools_files_read() {
        let xml = "\u{feff}<?xml version=\"1.0\"?>
            <ComicInfo xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">
              <Series> Solo
                Leveling </Series><Number> 007 </Number><Title/>
              <Summary>Long</Summary><Manga>YesAndRightToLeft</Manga>
              <Pages><Page Image=\"0\"/><Title>not this</Title></Pages>
            </ComicInfo>";
        let read = ComicInfo::parse(xml).unwrap();
        assert_eq!(read.series.as_deref(), Some("Solo Leveling"));
        assert_eq!(read.number, ChapterNo::parse("7"));
        assert_eq!(read.title, None);
        for odd in ["", "-1", "1-3", "1AU", "½", "NaN"] {
            let xml = format!("<ComicInfo><Series>A</Series><Number>{odd}</Number></ComicInfo>");
            let read = ComicInfo::parse(&xml).unwrap();
            assert_eq!(read.number, None, "{odd}");
            assert_eq!(read.series.as_deref(), Some("A"));
        }
    }

    #[test]
    fn bad_xml_is_nothing() {
        let bomb = "<!DOCTYPE x [<!ENTITY a \"aaaaaaaaaa\"><!ENTITY b \"&a;&a;&a;&a;\">]>
            <ComicInfo><Series>&b;</Series></ComicInfo>";
        let deep = "<a>".repeat(200_000);
        // Each element takes many times its length in memory.
        let many = format!("<ComicInfo>{}</ComicInfo>", "<a/>".repeat(200_000));
        for bad in [
            "",
            "hello",
            "<ComicInfo><Series>A",
            "<html></html>",
            bomb,
            &deep,
            &many,
        ] {
            assert_eq!(ComicInfo::parse(bad), None);
        }
    }

    #[test]
    fn a_long_field_is_cut() {
        let xml = format!(
            "<ComicInfo><Title>{}</Title></ComicInfo>",
            "x".repeat(500_000)
        );
        let title = ComicInfo::parse(&xml).unwrap().title.unwrap();
        assert_eq!(title.len(), MAX_TEXT);
    }

    #[test]
    fn it_is_found_in_archives_and_image_folders() {
        let dir = tempfile::tempdir().unwrap();
        let want = info("A", "2.5", Some("T"));
        let xml = want.to_xml();
        let cbz = dir.path().join("root.CBZ");
        archive(&cbz, &[("001.png", b"x"), (FILE_NAME, xml.as_bytes())]);
        assert_eq!(ComicInfo::read(&cbz), Some(want.clone()));

        let nested = dir.path().join("nested.zip");
        let other = info("Other", "9", None).to_xml();
        archive(
            &nested,
            &[
                ("__MACOSX/A/._ComicInfo.xml", b"junk"),
                ("A/extras/ComicInfo.xml", other.as_bytes()),
                ("A/comicinfo.xml", xml.as_bytes()),
            ],
        );
        assert_eq!(ComicInfo::read(&nested), Some(want.clone()));

        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        assert_eq!(ComicInfo::read(&folder), None);
        fs::write(folder.join(FILE_NAME), &xml).unwrap();
        assert_eq!(ComicInfo::read(&folder), Some(want));
    }

    #[test]
    fn files_without_a_readable_one_have_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.cbz");
        assert_eq!(ComicInfo::read(&path), None, "missing");
        fs::write(&path, "not a zip").unwrap();
        assert_eq!(ComicInfo::read(&path), None, "not a zip");
        archive(&path, &[("001.png", b"x")]);
        assert_eq!(ComicInfo::read(&path), None, "no ComicInfo.xml");
        archive(&path, &[(FILE_NAME, b"<ComicInfo>\xff\xfe</ComicInfo>")]);
        assert_eq!(ComicInfo::read(&path), None, "not UTF-8");
        // Valid but for its size; deflated it's a few hundred kilobytes less than it claims.
        let mut huge = b"<ComicInfo><Number>3</Number></ComicInfo>".to_vec();
        huge.resize(MAX_BYTES + 1, b' ');
        archive(&path, &[(FILE_NAME, &huge)]);
        assert_eq!(ComicInfo::read(&path), None, "too big");
        huge.truncate(MAX_BYTES);
        archive(&path, &[(FILE_NAME, &huge)]);
        assert!(ComicInfo::read(&path).is_some(), "just small enough");
    }
}
