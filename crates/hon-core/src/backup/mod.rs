//! What a hon backup holds and the file it's kept in: a zip of JSON and settings files.
//! Reading one checks all of it before anything is restored, since the file may be damaged,
//! made by a newer hon, or tampered with. Series are named by their title keys, never by
//! database id, so a backup fits any hon.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::db::{now, tidy};
use crate::model::{ChapterNo, Kind};
use crate::plugins::index::valid_pubkey;
use crate::plugins::runtime::display_text;
use crate::plugins::settings::valid_saved;
use crate::plugins::source::valid_id;

mod file;

pub use file::{CONFIG, Contents, GUI, encode, read, write};

/// Bumped when an older hon could no longer restore a backup correctly. A new optional
/// field doesn't need it.
pub const FORMAT: u32 = 1;

/// What made the backup, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    /// The version of hon that made it.
    pub hon: String,
    /// Unix seconds.
    pub created_at: i64,
}

impl Manifest {
    pub fn new() -> Manifest {
        Manifest {
            format: FORMAT,
            hon: env!("CARGO_PKG_VERSION").to_string(),
            created_at: now(),
        }
    }
}

impl Default for Manifest {
    fn default() -> Manifest {
        Manifest::new()
    }
}

/// The part of a backup that comes from the database.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Library {
    /// The manga.
    pub series: Vec<SavedSeries>,
    /// The novels, apart from the manga because the two may go by the same title. `None` in a
    /// backup from before hon had novels, which says nothing about them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub novels: Option<Vec<SavedSeries>>,
    #[serde(default)]
    pub repos: Vec<SavedRepo>,
    /// `None` in a backup from before hon had categories, which says nothing about them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub categories: Option<SavedCategories>,
}

/// The user's categories, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCategories {
    /// In the user's order.
    pub names: Vec<String>,
    #[serde(default)]
    pub new_series: SavedNewSeries,
}

/// Where series added to the library go.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SavedNewSeries {
    #[default]
    Ask,
    Uncategorized,
    Category(String),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedSeries {
    /// The normalized title it was first found under.
    pub key: String,
    pub title: String,
    /// The other normalized titles it goes by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// When it was added to the library; `None` when it isn't in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub progress: Vec<SavedProgress>,
    /// Where it was found.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SavedSource>,
    /// The chapters its sources listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chapters: Vec<SavedChapter>,
    /// Its tracker entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<SavedLink>,
    /// The names of the categories it's in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
}

impl SavedSeries {
    /// Every key it's found by, the primary one first.
    pub fn keys(&self) -> Vec<String> {
        std::iter::once(&self.key)
            .chain(&self.aliases)
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedProgress {
    pub chapter: String,
    pub read: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_page: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSource {
    pub source: String,
    pub id: String,
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedChapter {
    pub chapter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found_at: Option<i64>,
    pub source: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedLink {
    pub tracker: String,
    pub account: String,
    /// `None` when the user chose not to track the series.
    pub remote_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// A source repo: where it is and the key pinned for it. Never its files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedRepo {
    pub name: String,
    /// The index URL, the folder, or `git:<url>`, as the database has it.
    pub location: String,
    pub pubkey: String,
    /// The ids of the sources installed from it.
    #[serde(default)]
    pub sources: Vec<String>,
    /// What the user set for each of them: source to setting to value. A source left as it
    /// comes isn't in it. `None` in a backup from before sources had settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<BTreeMap<String, BTreeMap<String, String>>>,
}

impl Library {
    /// Its manga and its novels.
    pub fn all_series(&self) -> impl Iterator<Item = &SavedSeries> {
        self.series.iter().chain(self.novels.iter().flatten())
    }

    /// Whether it has settings: where new series go, or a source's.
    pub fn has_settings(&self) -> bool {
        self.categories
            .as_ref()
            .is_some_and(|c| c.new_series != SavedNewSeries::Ask)
            || self
                .repos
                .iter()
                .flat_map(|r| &r.settings)
                .any(|s| !s.is_empty())
    }

    /// Checks everything a restore relies on, and makes what gets shown safe to print. Times
    /// in the future become now, or they'd win every merge from then on.
    fn check(&mut self) -> anyhow::Result<()> {
        check_series(&mut self.series, Kind::Manga)?;
        if let Some(novels) = &mut self.novels {
            check_series(novels, Kind::Novel)?;
        }
        self.check_categories()?;
        let mut locations = HashSet::new();
        for repo in &mut self.repos {
            repo.name = display_text(&repo.name);
            if repo.location.is_empty() || repo.location.chars().any(char::is_control) {
                bail!("a source repo has an invalid address");
            }
            let location = &repo.location;
            if !locations.insert(location.clone()) {
                bail!("the source repo {location} is in it more than once");
            }
            if !valid_pubkey(&repo.pubkey) {
                bail!("the source repo {location} has an invalid signing key");
            }
            if let Some(id) = repo.sources.iter().find(|id| !valid_id(id)) {
                bail!("{id:?} is not a valid source id");
            }
            for (id, saved) in repo.settings.iter().flatten() {
                if !repo.sources.contains(id) {
                    bail!("it has settings for {id:?}, which isn't one of its sources");
                }
                if !saved
                    .iter()
                    .all(|(setting, value)| valid_saved(setting, value))
                {
                    bail!("a setting of the source {id} is invalid");
                }
            }
        }
        Ok(())
    }

    /// Spells every category as `categories` first does, whatever its case elsewhere.
    fn check_categories(&mut self) -> anyhow::Result<()> {
        let mut names: Vec<String> = Vec::new();
        let mut spelled: HashMap<String, String> = HashMap::new();
        if let Some(categories) = &self.categories {
            for name in &categories.names {
                let name = tidy(&display_text(name));
                if name.is_empty() {
                    bail!("a category has no name");
                }
                spelled.entry(name.to_lowercase()).or_insert_with(|| {
                    names.push(name.clone());
                    name
                });
            }
        }
        let known = |name: &str| {
            let name = tidy(&display_text(name));
            spelled
                .get(&name.to_lowercase())
                .cloned()
                .with_context(|| format!("it has no category {name:?}, but uses it"))
        };
        for s in self
            .series
            .iter_mut()
            .chain(self.novels.iter_mut().flatten())
        {
            for name in &mut s.categories {
                *name = known(name)?;
            }
        }
        if let Some(categories) = &mut self.categories {
            if let SavedNewSeries::Category(name) = &mut categories.new_series {
                *name = known(name)?;
            }
            categories.names = names;
        }
        Ok(())
    }
}

fn check_series(series: &mut [SavedSeries], kind: Kind) -> anyhow::Result<()> {
    let now = now();
    let mut keys = HashSet::new();
    for s in series {
        s.title = display_text(&s.title);
        let title = s.title.clone();
        s.aliases.retain(|a| *a != s.key);
        for key in s.keys() {
            if !keys.insert(key) {
                bail!("\"{title}\" is in it more than once");
            }
        }
        s.added_at = s.added_at.map(|at| at.clamp(0, now));
        for p in &mut s.progress {
            p.chapter = number(&p.chapter, kind).with_context(|| format!("in \"{title}\""))?;
            p.updated_at = p.updated_at.clamp(0, now);
        }
        for c in &mut s.chapters {
            c.chapter = number(&c.chapter, kind).with_context(|| format!("in \"{title}\""))?;
            c.title = c.title.as_deref().map(display_text);
            c.found_at = c.found_at.map(|at| at.clamp(0, now));
        }
        for found in &mut s.sources {
            found.title = display_text(&found.title);
        }
        for link in &mut s.links {
            link.title = link.title.as_deref().map(display_text);
        }
    }
    Ok(())
}

/// `chapter` as the database writes it. Only novels have volumes.
fn number(chapter: &str, kind: Kind) -> anyhow::Result<String> {
    let number = match kind {
        Kind::Manga => ChapterNo::parse(chapter),
        Kind::Novel => ChapterNo::parse_key(chapter),
    };
    Ok(number
        .with_context(|| format!("{chapter:?} is not a chapter number"))?
        .to_string())
}

#[cfg(test)]
mod tests;
