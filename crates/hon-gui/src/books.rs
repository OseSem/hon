//! What a novel's EPUBs say that its page shows: who wrote it, each volume's cover, and how
//! long each chapter is. Read in the background when the page opens, and kept until hon
//! closes.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::{SinkExt, Stream};
use hon_core::epub::Book;
use hon_core::model::{ChapterNo, ChapterRef, normalize_title};
use hon_core::novels::chapter_place;
use hon_core::text::minutes;
use tokio::runtime::Handle;

use crate::covers::Covers;
use crate::ui::Picture;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub authors: Vec<String>,
    /// By [`volume_name`].
    pub covers: HashMap<String, Picture>,
    pub words: HashMap<ChapterNo, usize>,
    /// The files read, or being read.
    files: HashSet<PathBuf>,
    /// How many chapters and downloads there were when the files were last looked for.
    seen: (usize, usize),
}

#[derive(Debug, Clone)]
pub enum Found {
    Authors(Vec<String>),
    Cover(String, PathBuf),
    Words(Vec<(ChapterNo, usize)>),
}

/// "Volume 3", or what chapters that aren't in one are under.
pub fn volume_name(n: ChapterNo) -> String {
    match n.volume() {
        Some(volume) => format!("Volume {volume}"),
        None => "Not in a volume yet".into(),
    }
}

/// A file, and the chapters it has by their place in it.
type File = (PathBuf, Vec<(ChapterNo, u32)>);

impl Facts {
    pub fn take(&mut self, found: Found) {
        match found {
            Found::Authors(names) if self.authors.is_empty() => self.authors = names,
            Found::Authors(_) => {}
            Found::Cover(volume, file) => {
                self.covers.insert(volume, Picture::from_path(&file));
            }
            Found::Words(words) => self.words.extend(words),
        }
    }

    /// The files with these chapters that weren't read yet; they count as read from now on.
    pub fn unread_files(
        &mut self,
        chapters: &[ChapterRef],
        downloads: &[(ChapterNo, PathBuf)],
    ) -> Vec<File> {
        let now = (chapters.len(), downloads.len());
        if std::mem::replace(&mut self.seen, now) == now {
            return Vec::new();
        }
        let mut files: Vec<File> = Vec::new();
        for ch in chapters {
            let own = || {
                let (_, path) = downloads.iter().find(|(n, _)| *n == ch.number)?;
                Some((path.clone(), 1))
            };
            let Some((path, place)) = chapter_place(ch).or_else(own) else {
                continue;
            };
            if self.files.contains(&path) {
                continue;
            }
            match files.last_mut().filter(|(p, _)| *p == path) {
                Some((_, chapters)) => chapters.push((ch.number, place)),
                None => files.push((path, vec![(ch.number, place)])),
            }
        }
        self.files.extend(files.iter().map(|(p, _)| p.clone()));
        files
    }

    /// The words left to read in `chapters`, each with how many percent of it was read.
    /// `None` until every chapter was counted.
    pub fn words_left(&self, chapters: impl Iterator<Item = (ChapterNo, u32)>) -> Option<usize> {
        let mut left = 0;
        for (n, percent) in chapters.filter(|(_, percent)| *percent < 100) {
            left += self.words.get(&n)? * (100 - percent as usize) / 100;
        }
        Some(left)
    }
}

/// "about 8 hours left".
pub fn time_left(words: usize) -> String {
    match minutes(words) {
        m if m < 55 => format!("about {m} min left"),
        m if m < 90 => "about an hour left".into(),
        m => format!("about {} hours left", (m + 30) / 60),
    }
}

/// 4180 as "4,180".
pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// Reads `files` of the novel `title`, one after another.
pub fn read(
    covers: Covers,
    title: &str,
    files: Vec<File>,
    rt: &Handle,
) -> impl Stream<Item = Found> + use<> {
    let title = normalize_title(title);
    let (mut tx, rx) = futures::channel::mpsc::channel(8);
    rt.spawn(async move {
        let mut covered = HashSet::new();
        for (path, chapters) in files {
            let volume = chapters[0].0;
            let name = volume_name(volume);
            if volume.volume().is_some()
                && covered.insert(name.clone())
                && let Some(cover) = covers.book_cover(&format!("{title} {name}"), &path).await
                && tx.send(Found::Cover(name, cover)).await.is_err()
            {
                return;
            }
            let read = tokio::task::spawn_blocking(move || count(&path, &chapters)).await;
            let Ok(Some((authors, words))) = read else {
                continue;
            };
            let authors = Found::Authors(authors);
            if tx.send(authors).await.is_err() || tx.send(Found::Words(words)).await.is_err() {
                return;
            }
        }
    });
    rx
}

type Counted = (Vec<String>, Vec<(ChapterNo, usize)>);

fn count(path: &Path, chapters: &[(ChapterNo, u32)]) -> Option<Counted> {
    let book = Arc::new(Book::open(path).ok()?);
    let words = chapters
        .iter()
        .filter_map(|(n, place)| Some((*n, book.text(*place).ok()?.words())));
    Some((book.authors.clone(), words.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hon_core::novels;

    fn no(s: &str) -> ChapterNo {
        ChapterNo::parse_key(s).unwrap()
    }

    #[test]
    fn a_file_is_read_once() {
        let chapter = |number: &str, id: &str| ChapterRef {
            source: novels::id(),
            id: id.into(),
            number: no(number),
            title: None,
            published: None,
        };
        let mut chapters = vec![
            chapter("1:1", "1:/a.epub"),
            chapter("1:2", "2:/a.epub"),
            chapter("2:1", "1:/b.epub"),
        ];
        let mut facts = Facts::default();
        let files = facts.unread_files(&chapters, &[]);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].1, [(no("1:1"), 1), (no("1:2"), 2)]);
        assert!(facts.unread_files(&chapters, &[]).is_empty());
        chapters.push(chapter("3:1", "1:/c.epub"));
        let files = facts.unread_files(&chapters, &[]);
        assert_eq!(files.len(), 1, "only the new one");
        assert_eq!(files[0].0, Path::new("/c.epub"));
    }

    #[test]
    fn the_time_left_waits_for_every_chapter_to_be_counted() {
        let mut facts = Facts::default();
        facts.take(Found::Words(vec![(no("1"), 1000), (no("2"), 2000)]));
        let left = |at: &[(&str, u32)]| facts.words_left(at.iter().map(|(n, p)| (no(n), *p)));
        assert_eq!(left(&[("1", 50), ("2", 0)]), Some(2500));
        assert_eq!(left(&[("1", 100), ("3", 100)]), Some(0));
        assert_eq!(left(&[("1", 0), ("3", 0)]), None);
        assert_eq!(time_left(250), "about 1 min left");
        assert_eq!(time_left(15_000), "about an hour left");
        assert_eq!(time_left(120_000), "about 8 hours left");
        assert_eq!(thousands(4180), "4,180");
        assert_eq!(thousands(980), "980");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
