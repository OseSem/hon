use std::sync::Arc;
use std::time::Duration;

use anyhow::bail;

use crate::model::{ChapterRef, Kind, MangaRef, PageRef, SourceId};
use crate::text::ChapterText;

pub const USER_AGENT: &str = concat!("hon/", env!("CARGO_PKG_VERSION"));
/// For sites that turn away clients that don't look like a browser.
pub const BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
(KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";

#[async_trait::async_trait]
pub trait Source: Send + Sync {
    fn id(&self) -> SourceId;
    /// The language of its chapters, when it's known.
    fn language(&self) -> Option<&str> {
        None
    }
    async fn search(&self, query: &str) -> anyhow::Result<Vec<MangaRef>>;
    /// Hosted English chapters only, sorted ascending, one entry per ChapterNo.
    async fn chapters(&self, manga: &MangaRef) -> anyhow::Result<Vec<ChapterRef>>;
    async fn pages(&self, chapter: &ChapterRef) -> anyhow::Result<Vec<PageRef>>;
    /// The bytes of a page, or of an image in a novel's text.
    async fn fetch_page(&self, page: &PageRef) -> anyhow::Result<Vec<u8>>;

    /// Whether its chapters are read with `pages` or, a novel's, with `text`.
    fn kind(&self) -> Kind {
        Kind::Manga
    }

    async fn text(&self, _chapter: &ChapterRef) -> anyhow::Result<ChapterText> {
        bail!("{} has no novels", self.id().name())
    }
}

/// The ones of `sources` that have `kind`.
pub fn of_kind(sources: Vec<Arc<dyn Source>>, kind: Kind) -> Vec<Arc<dyn Source>> {
    sources.into_iter().filter(|s| s.kind() == kind).collect()
}

pub fn http_client() -> reqwest::Client {
    http_client_builder()
        .build()
        .expect("static reqwest client config is valid")
}

/// The timeout, user agent and compression every hon client uses.
pub fn http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(USER_AGENT)
        .gzip(true)
}
