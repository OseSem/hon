//! Literata, a typeface made for reading books, which hon offers to download the first time
//! a novel is opened. It isn't part of the app, since not everyone reads novels, and what
//! the system has is there to use instead.

use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use hon_core::plugins::runtime::sha256_hex;

pub const FAMILY: &str = "Literata";
/// What the download comes to, for the question.
pub const SIZE: &str = "1.3 MB";

struct File {
    url: &'static str,
    sha256: &'static str,
}

/// From the designers' own repos, each at one commit. Figtree's italic goes with them: hon
/// has the rest of Figtree, whose italic only novels use.
const FILES: [File; 5] = [
    File {
        url: "https://raw.githubusercontent.com/googlefonts/literata/0c2761b727a1b3a7cffd313c37f0f5163dfc7a63/fonts/ttf/Literata-Regular.ttf",
        sha256: "0390890de9bb9d5862a6ba4125b82c61792ccc3d66b63e73eee75c1a16fcd208",
    },
    File {
        url: "https://raw.githubusercontent.com/googlefonts/literata/0c2761b727a1b3a7cffd313c37f0f5163dfc7a63/fonts/ttf/Literata-Italic.ttf",
        sha256: "198f70cc9a17bab578553fa274b81984d58c440efe26bc06f1d841c194b6691a",
    },
    File {
        url: "https://raw.githubusercontent.com/googlefonts/literata/0c2761b727a1b3a7cffd313c37f0f5163dfc7a63/fonts/ttf/Literata-Bold.ttf",
        sha256: "b6af95b3b443cdbce964aa06741596987f2f5c3ede46a2bc846e5addd99d061f",
    },
    File {
        url: "https://raw.githubusercontent.com/googlefonts/literata/0c2761b727a1b3a7cffd313c37f0f5163dfc7a63/fonts/ttf/Literata-BoldItalic.ttf",
        sha256: "1dade59381ad02f4679d7e993a7a406472e587ac332af7a6168d3ad9214a99dc",
    },
    File {
        url: "https://raw.githubusercontent.com/erikdkennedy/figtree/032dfa7fe219ef3a02890d6d3add84eacc9aebfe/fonts/ttf/Figtree-Italic.ttf",
        sha256: "462e367f49de2d2b09b712be18a4026c66f196455388d904f1038e8d1c859e11",
    },
];

impl File {
    fn name(&self) -> &'static str {
        self.url.rsplit('/').next().unwrap_or(self.url)
    }

    fn check(&self, bytes: &[u8]) -> anyhow::Result<()> {
        ensure!(
            sha256_hex(bytes) == self.sha256,
            "{} isn't the file hon expected",
            self.name()
        );
        Ok(())
    }
}

/// Each file's contents.
pub type Fonts = Vec<Vec<u8>>;

fn folder(data: &Path) -> PathBuf {
    data.join("fonts")
}

/// What was downloaded before, if all of it is there.
pub fn saved(data: &Path) -> Option<Fonts> {
    let folder = folder(data);
    let read = |f: &File| {
        let bytes = std::fs::read(folder.join(f.name())).ok()?;
        f.check(&bytes).ok().map(|()| bytes)
    };
    FILES.iter().map(read).collect()
}

/// Downloads the fonts, and keeps them in `data` for the next start.
pub async fn download(http: reqwest::Client, data: PathBuf) -> anyhow::Result<Fonts> {
    let http = &http;
    let get = |f: &'static File| async move {
        let answer = http.get(f.url).send().await?.error_for_status()?;
        let bytes = answer.bytes().await?.to_vec();
        f.check(&bytes)?;
        anyhow::Ok(bytes)
    };
    let fonts = futures::future::try_join_all(FILES.iter().map(get)).await?;
    save(&data, &fonts).context("saving the fonts")?;
    Ok(fonts)
}

fn save(data: &Path, fonts: &Fonts) -> std::io::Result<()> {
    let folder = folder(data);
    std::fs::create_dir_all(&folder)?;
    for (f, bytes) in FILES.iter().zip(fonts) {
        std::fs::write(folder.join(f.name()), bytes)?;
    }
    Ok(())
}

/// Hands gpui the fonts.
pub fn add(fonts: Fonts, cx: &gpui::App) -> anyhow::Result<()> {
    let fonts = fonts.into_iter().map(std::borrow::Cow::Owned).collect();
    cx.text_system().add_fonts(fonts)?;
    crate::novel::fonts_changed();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_files_hon_knows_are_used() {
        let dir = tempfile::tempdir().unwrap();
        assert!(saved(dir.path()).is_none(), "nothing there yet");
        let other = vec![b"not a font".to_vec(); FILES.len()];
        save(dir.path(), &other).unwrap();
        assert!(dir.path().join("fonts/Literata-Regular.ttf").exists());
        assert!(saved(dir.path()).is_none());
        let wrong = FILES[0].check(b"not a font").unwrap_err().to_string();
        assert_eq!(wrong, "Literata-Regular.ttf isn't the file hon expected");
    }

    #[tokio::test]
    #[ignore = "downloads 1.3 MB"]
    async fn the_download_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let http = hon_core::sources::http_client();
        let fonts = download(http, dir.path().to_path_buf()).await.unwrap();
        assert_eq!(saved(dir.path()), Some(fonts));
    }
}
