use std::fs::File;
use std::io::{BufWriter, Read, Seek, Write};
use std::path::Path;

use anyhow::Context;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::comicinfo::{self, ComicInfo};

/// Pages are stored uncompressed (images are already compressed) as `001.ext`, `002.ext`, …,
/// with a `ComicInfo.xml` after them when there's anything to put in it.
pub fn write_cbz(pages: &[Vec<u8>], info: &ComicInfo, dest: &Path) -> anyhow::Result<()> {
    let mut zip = ZipWriter::new(BufWriter::new(File::create(dest)?));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (i, bytes) in pages.iter().enumerate() {
        zip.start_file(super::page_name(i, bytes)?, options)?;
        zip.write_all(bytes)?;
    }
    if *info != comicinfo::NOTHING {
        // At the top and in this case, or Komga doesn't see it.
        zip.start_file(comicinfo::FILE_NAME, options)?;
        zip.write_all(info.to_xml().as_bytes())?;
    }
    zip.finish()?.flush()?;
    Ok(())
}

/// A zip archive's pages: its image entries, in name order with numbers compared as numbers
/// (`page2` before `page10`), so other tools' archives read in order too. Each page is read
/// when asked for.
pub struct Zip<R> {
    zip: ZipArchive<R>,
    /// The image entries' indexes, in page order.
    pages: Vec<usize>,
}

impl<R: Read + Seek> Zip<R> {
    pub fn open(archive: R) -> anyhow::Result<Zip<R>> {
        let mut zip = ZipArchive::new(archive)?;
        let mut pages = Vec::new();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            if entry.is_dir() {
                continue;
            }
            // The header says whether it's an image, so other entries are never inflated.
            let mut head = Vec::new();
            entry.by_ref().take(16).read_to_end(&mut head)?;
            if image::guess_format(&head).is_ok() {
                pages.push((entry.name()?.into_owned(), i));
            }
        }
        pages.sort_by_cached_key(|(name, _)| super::natural(name));
        Ok(Zip {
            zip,
            pages: pages.into_iter().map(|(_, i)| i).collect(),
        })
    }

    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.pages.len()
    }

    pub fn page(&mut self, page: usize) -> anyhow::Result<Vec<u8>> {
        let index = *self.pages.get(page).context("no such page")?;
        let mut entry = self.zip.by_index(index)?;
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use zip::{CompressionMethod, ZipArchive};

    use super::*;
    use crate::download::test_images;

    #[test]
    fn cbz_has_ordered_entries() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("c.cbz");
        let pages = vec![
            test_images::jpeg_rgb(),
            test_images::jpeg_gray(),
            test_images::png(),
        ];
        write_cbz(&pages, &comicinfo::NOTHING, &dest).unwrap();

        let mut zip = ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
        let names: Vec<_> = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        assert_eq!(names, ["001.jpg", "002.jpg", "003.png"]);
        for (i, page) in pages.iter().enumerate() {
            let mut entry = zip.by_index(i).unwrap();
            assert_eq!(entry.compression(), CompressionMethod::Stored);
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            assert_eq!(&bytes, page);
        }
    }

    #[test]
    fn comicinfo_goes_in_after_the_pages_and_isnt_one() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("c.cbz");
        let info = ComicInfo {
            series: Some("Re:Zero".into()),
            ..comicinfo::NOTHING
        };
        write_cbz(&[test_images::png()], &info, &dest).unwrap();

        let mut zip = ZipArchive::new(File::open(&dest).unwrap()).unwrap();
        let names: Vec<_> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
        assert_eq!(names, ["001.png", "ComicInfo.xml"]);
        let mut xml = String::new();
        let mut entry = zip.by_name("ComicInfo.xml").unwrap();
        entry.read_to_string(&mut xml).unwrap();
        assert_eq!(xml, info.to_xml());

        assert_eq!(Zip::open(File::open(&dest).unwrap()).unwrap().len(), 1);
    }
}
