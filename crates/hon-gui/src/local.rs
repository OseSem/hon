//! Reading downloaded chapters from disk instead of their source.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, anyhow};
use hon_core::download::read_chapter;
use hon_core::model::{ChapterNo, ChapterRef, MangaRef, PageRef, SourceId};
use hon_core::sources::Source;

/// Page URLs of downloaded pages start with this, then the file and the page number.
const SCHEME: &str = "hon-download:";

/// What chapters read from disk count as being on, when there's no source.
pub fn id() -> SourceId {
    SourceId::new("downloads", "Downloads")
}

/// A chapter only on disk, as the chapter lists show it.
pub fn chapter(number: ChapterNo, path: &std::path::Path) -> ChapterRef {
    ChapterRef {
        source: id(),
        id: path.display().to_string(),
        number,
        title: None,
        published: None,
    }
}

/// A chapter's pages, read from its file.
type Pages = Arc<Vec<Vec<u8>>>;

/// Serves downloaded chapters from their files, and everything else from `online`, the
/// series' source, when there is one.
pub struct Downloads {
    files: HashMap<ChapterNo, PathBuf>,
    online: Option<Arc<dyn Source>>,
    /// The chapter read last, so its pages are read from disk once.
    open: Mutex<Option<(PathBuf, Pages)>>,
}

impl Downloads {
    pub fn new(files: &[(ChapterNo, PathBuf)], online: Option<Arc<dyn Source>>) -> Downloads {
        Downloads {
            files: files.iter().cloned().collect(),
            online,
            open: Mutex::new(None),
        }
    }

    async fn pages_of(&self, path: &std::path::Path) -> anyhow::Result<Pages> {
        if let Some((open, pages)) = &*self.open.lock().unwrap_or_else(|p| p.into_inner())
            && open == path
        {
            return Ok(pages.clone());
        }
        let file = path.to_path_buf();
        let pages = tokio::task::spawn_blocking(move || read_chapter(&file)).await??;
        let pages = Arc::new(pages);
        *self.open.lock().unwrap_or_else(|p| p.into_inner()) =
            Some((path.to_path_buf(), pages.clone()));
        Ok(pages)
    }

    fn online(&self) -> anyhow::Result<&Arc<dyn Source>> {
        self.online
            .as_ref()
            .ok_or_else(|| anyhow!("this chapter isn't downloaded, and no source has the series"))
    }
}

#[async_trait::async_trait]
impl Source for Downloads {
    fn id(&self) -> SourceId {
        self.online.as_ref().map(|s| s.id()).unwrap_or_else(id)
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<MangaRef>> {
        self.online()?.search(query).await
    }

    async fn chapters(&self, manga: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
        self.online()?.chapters(manga).await
    }

    async fn pages(&self, chapter: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
        let Some(path) = self.files.get(&chapter.number) else {
            return self.online()?.pages(chapter).await;
        };
        let pages = self.pages_of(path).await?;
        Ok((0..pages.len())
            .map(|i| PageRef {
                url: format!("{SCHEME}{i}:{}", path.display()),
            })
            .collect())
    }

    async fn fetch_page(&self, page: &PageRef) -> anyhow::Result<Vec<u8>> {
        let Some(rest) = page.url.strip_prefix(SCHEME) else {
            return self.online()?.fetch_page(page).await;
        };
        let (index, path) = rest.split_once(':').context("a malformed page")?;
        let index: usize = index.parse()?;
        let pages = self.pages_of(std::path::Path::new(path)).await?;
        pages
            .get(index)
            .cloned()
            .ok_or_else(|| anyhow!("page {} isn't in the file", index + 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hon_core::download::{Format, chapter_path, test_images, write_chapter};

    fn no(n: &str) -> ChapterNo {
        ChapterNo::parse(n).unwrap()
    }

    struct Online;

    #[async_trait::async_trait]
    impl Source for Online {
        fn id(&self) -> SourceId {
            SourceId::new("web", "Web")
        }

        async fn search(&self, _: &str) -> anyhow::Result<Vec<MangaRef>> {
            Ok(Vec::new())
        }

        async fn chapters(&self, _: &MangaRef) -> anyhow::Result<Vec<ChapterRef>> {
            Ok(Vec::new())
        }

        async fn pages(&self, _: &ChapterRef) -> anyhow::Result<Vec<PageRef>> {
            Ok(vec![PageRef {
                url: "https://web/1.jpg".into(),
            }])
        }

        async fn fetch_page(&self, page: &PageRef) -> anyhow::Result<Vec<u8>> {
            Ok(page.url.clone().into_bytes())
        }
    }

    fn on(source: SourceId, n: &str) -> ChapterRef {
        ChapterRef {
            source,
            id: n.into(),
            number: no(n),
            title: None,
            published: None,
        }
    }

    #[tokio::test]
    async fn downloaded_chapters_come_from_disk_and_the_rest_from_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let pages = vec![test_images::jpeg_rgb(), test_images::jpeg_gray()];
        let path = chapter_path(dir.path(), "T", no("2"), Format::Cbz);
        write_chapter(&pages, Format::Cbz, &path).unwrap();
        let source = Downloads::new(&[(no("2"), path)], Some(Arc::new(Online)));
        assert_eq!(
            source.id().slug(),
            "web",
            "progress stays on the series' source"
        );

        let local = source
            .pages(&on(SourceId::new("web", "Web"), "2"))
            .await
            .unwrap();
        assert_eq!(local.len(), 2);
        assert_eq!(source.fetch_page(&local[1]).await.unwrap(), pages[1]);

        let remote = source
            .pages(&on(SourceId::new("web", "Web"), "3"))
            .await
            .unwrap();
        assert_eq!(
            source.fetch_page(&remote[0]).await.unwrap(),
            b"https://web/1.jpg"
        );
    }

    #[tokio::test]
    async fn without_a_source_only_downloads_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = chapter_path(dir.path(), "T", no("1"), Format::Images);
        write_chapter(&[test_images::png()], Format::Images, &path).unwrap();
        let source = Downloads::new(&[(no("1"), path.clone())], None);
        assert_eq!(source.id(), id());
        let pages = source.pages(&chapter(no("1"), &path)).await.unwrap();
        assert_eq!(pages.len(), 1);
        assert!(source.pages(&on(id(), "2")).await.is_err());
    }
}
