//! A series in the library folders: comics, or a novel's EPUBs.

use std::path::Path;

use hon_core::local::LocalSeries;
use hon_core::model::Kind;
use hon_core::novels::NovelSeries;
use hon_core::search::{SourceSummary, TitleGroup};

#[derive(Debug, Clone)]
pub enum OnDisk {
    Comic(LocalSeries),
    Novel(NovelSeries),
}

impl OnDisk {
    pub fn kind(&self) -> Kind {
        match self {
            OnDisk::Comic(_) => Kind::Manga,
            OnDisk::Novel(_) => Kind::Novel,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            OnDisk::Comic(s) => &s.title,
            OnDisk::Novel(s) => &s.title,
        }
    }

    pub fn keys(&self) -> Vec<String> {
        match self {
            OnDisk::Comic(s) => s.keys(),
            OnDisk::Novel(s) => vec![s.key()],
        }
    }

    /// The file or folder that tells it from the others: a novel's first file.
    pub fn path(&self) -> &Path {
        match self {
            OnDisk::Comic(s) => &s.path,
            OnDisk::Novel(s) => {
                let volume = s.volumes.first().map(|v| &v.path);
                volume
                    .or(s.chapters.first().map(|c| &c.path))
                    .map_or(Path::new(""), |p| p)
            }
        }
    }

    /// Where it is, as a list shows it.
    pub fn folder(&self) -> &Path {
        match self {
            OnDisk::Comic(s) => &s.path,
            OnDisk::Novel(_) => self.path().parent().unwrap_or(self.path()),
        }
    }

    pub fn has_own_cover(&self) -> bool {
        match self {
            OnDisk::Comic(s) => s.cover.is_some(),
            // Finding out takes opening it. A book nearly always has one.
            OnDisk::Novel(s) => s.books().next().is_some(),
        }
    }

    /// As a search result with its files the only source.
    pub fn group(&self) -> TitleGroup {
        let source = match self {
            OnDisk::Comic(s) => SourceSummary::new(s.manga(), s.chapter_refs()),
            OnDisk::Novel(s) => SourceSummary::new(s.manga(), s.chapter_refs()),
        };
        TitleGroup {
            kind: self.kind(),
            keys: self.keys(),
            title: self.title().to_string(),
            sources: vec![source],
            unavailable: Vec::new(),
        }
    }

    /// How much there is of it: "12 chapters", "3 volumes".
    pub fn size(&self) -> String {
        let count = |n: usize, one: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {one}s"),
        };
        match self {
            OnDisk::Comic(s) => count(s.chapters.len(), "chapter"),
            OnDisk::Novel(s) => {
                let volumes = s.volumes.iter().filter(|v| v.number.is_some()).count();
                match volumes {
                    0 => count(s.chapter_refs().len(), "chapter"),
                    n => count(n, "volume"),
                }
            }
        }
    }
}
