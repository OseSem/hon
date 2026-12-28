//! The chapters a series had on its sources when it was last looked up, so a reading tab
//! restored at start opens its reader at once while the look-up runs, rather than after it.
//! One file per series under `chapters/` in hon's data folder.

use std::path::{Path, PathBuf};

use hon_core::db::kind_of;
use hon_core::model::{ChapterNo, ChapterRef, MangaRef, SourceId};
use hon_core::search::{SourceSummary, TitleGroup};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Group {
    keys: Vec<String>,
    title: String,
    sources: Vec<Source>,
}

#[derive(Serialize, Deserialize)]
struct Source {
    slug: String,
    name: String,
    id: String,
    title: String,
    alt_titles: Vec<String>,
    url: String,
    chapters: Vec<Chapter>,
}

#[derive(Serialize, Deserialize)]
struct Chapter {
    id: String,
    number: String,
    title: Option<String>,
    /// RFC 3339, which keeps every digit, so a list read back equals the one saved.
    published: Option<String>,
}

fn file(dir: &Path, series: i64) -> PathBuf {
    dir.join(format!("{series}.json"))
}

/// Whether chapters were saved for `series`.
pub fn exists(dir: &Path, series: i64) -> bool {
    file(dir, series).exists()
}

/// Saves `group` as the chapters `series` had last. Which sources didn't answer isn't kept.
pub async fn save(dir: PathBuf, series: i64, group: TitleGroup) {
    let saved = Group {
        keys: group.keys,
        title: group.title,
        sources: group
            .sources
            .into_iter()
            .map(|s| Source {
                slug: s.manga.source.slug().to_string(),
                name: s.manga.source.name().to_string(),
                id: s.manga.id,
                title: s.manga.title,
                alt_titles: s.manga.alt_titles,
                url: s.manga.url,
                chapters: s
                    .chapters
                    .into_iter()
                    .map(|c| Chapter {
                        id: c.id,
                        number: c.number.to_string(),
                        title: c.title,
                        published: c.published.map(|t| t.to_string()),
                    })
                    .collect(),
            })
            .collect(),
    };
    let Ok(bytes) = serde_json::to_vec(&saved) else {
        return;
    };
    if tokio::fs::create_dir_all(&dir).await.is_ok() {
        let _ = tokio::fs::write(file(&dir, series), bytes).await;
    }
}

/// The chapters saved for `series`, if any were and they read back whole.
pub async fn load(dir: PathBuf, series: i64) -> Option<TitleGroup> {
    let bytes = tokio::fs::read(file(&dir, series)).await.ok()?;
    let saved: Group = serde_json::from_slice(&bytes).ok()?;
    let mut sources = Vec::new();
    for s in saved.sources {
        let source = SourceId::new(&s.slug, &s.name);
        let mut chapters = Vec::new();
        for c in s.chapters {
            let published = match c.published {
                Some(t) => Some(t.parse().ok()?),
                None => None,
            };
            chapters.push(ChapterRef {
                source: source.clone(),
                id: c.id,
                number: ChapterNo::parse_key(&c.number)?,
                title: c.title,
                published,
            });
        }
        let manga = MangaRef {
            source,
            id: s.id,
            title: s.title,
            alt_titles: s.alt_titles,
            url: s.url,
        };
        sources.push(SourceSummary::new(manga, chapters));
    }
    if sources.is_empty() {
        return None;
    }
    Some(TitleGroup {
        kind: kind_of(series),
        keys: saved.keys,
        title: saved.title,
        sources,
        unavailable: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chapters_read_back_as_saved() {
        let dir = tempfile::tempdir().unwrap();
        let source = SourceId::new("md", "MangaDex");
        let chapter = |n: &str, published: Option<jiff::Timestamp>| ChapterRef {
            source: source.clone(),
            id: format!("c{n}"),
            number: ChapterNo::parse(n).unwrap(),
            title: Some(format!("Chapter {n}")),
            published,
        };
        let at: jiff::Timestamp = "2026-12-10T09:41:07.123456789Z".parse().unwrap();
        let chapters = vec![chapter("1", None), chapter("10.5", Some(at))];
        let manga = MangaRef {
            source: source.clone(),
            id: "m".into(),
            title: "Blue Box".into(),
            alt_titles: vec!["Ao no Hako".into()],
            url: "https://example.org/m".into(),
        };
        let group = TitleGroup {
            kind: hon_core::model::Kind::Manga,
            keys: vec!["blue box".into(), "ao no hako".into()],
            title: "Blue Box".into(),
            sources: vec![SourceSummary::new(manga.clone(), chapters.clone())],
            unavailable: vec![SourceId::new("wc", "WeebCentral")],
        };
        save(dir.path().to_path_buf(), 7, group).await;
        let back = load(dir.path().to_path_buf(), 7).await.unwrap();
        assert_eq!(back.keys, ["blue box", "ao no hako"]);
        assert_eq!(back.sources[0].manga, manga);
        assert_eq!(back.sources[0].chapters, chapters, "equal to the digit");
        assert!(back.unavailable.is_empty());
        assert!(load(dir.path().to_path_buf(), 8).await.is_none());
    }
}
