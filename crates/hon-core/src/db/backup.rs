//! Taking the database's part of a backup, and putting one back.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use anyhow::Context;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

use super::{Db, NewSeries, Progress};
use crate::backup::{
    Library, SavedCategories, SavedChapter, SavedLink, SavedNewSeries, SavedProgress, SavedRepo,
    SavedSeries, SavedSource,
};
use crate::local;
use crate::model::ChapterNo;

/// What restoring does with the series already here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Adds what's missing and removes nothing.
    #[default]
    Merge,
    /// Leaves only what the backup has. Source repos and sources stay either way.
    Replace,
}

/// Whether a merge takes the backup's settings. Replacing always does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Settings {
    /// Only where this hon has none of its own.
    #[default]
    IfUnset,
    Yes,
    No,
}

impl Settings {
    /// Whether to take the backup's for something that's `unset` here, or isn't.
    pub fn takes(self, mode: Mode, unset: bool) -> bool {
        match self {
            _ if mode == Mode::Replace => true,
            Settings::IfUnset => unset,
            Settings::Yes => true,
            Settings::No => false,
        }
    }
}

/// A restore that isn't final yet: dropped before `commit`, the database is as it was.
pub struct Restore<'a> {
    tx: Transaction<'a>,
    /// The id here of each series in the backup, by its primary key there.
    pub ids: HashMap<String, i64>,
}

impl Restore<'_> {
    pub fn commit(self) -> anyhow::Result<()> {
        self.tx.commit().context("saving the restored library")
    }
}

impl Db {
    /// Everything a backup keeps of the database, all as of one moment, whatever another hon
    /// writes meanwhile. Progress waiting to be sent to a tracker isn't part of it.
    pub fn save_library(&self) -> anyhow::Result<Library> {
        let tx = self.conn.unchecked_transaction()?;
        let mut series: Vec<SavedSeries> = Vec::new();
        let mut at: HashMap<i64, usize> = HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT s.id, s.key, s.title, l.added_at
                 FROM series s LEFT JOIN library l ON l.series_id = s.id ORDER BY s.id",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                at.insert(r.get(0)?, series.len());
                series.push(SavedSeries {
                    key: r.get(1)?,
                    title: r.get(2)?,
                    added_at: r.get(3)?,
                    ..SavedSeries::default()
                });
            }
        }
        each(
            &tx,
            "SELECT series_id, key FROM series_alias ORDER BY key",
            |id, r| {
                let key: String = r.get(1)?;
                if let Some(s) = at.get(&id).map(|&i| &mut series[i])
                    && key != s.key
                {
                    s.aliases.push(key);
                }
                Ok(())
            },
        )?;
        each(
            &tx,
            "SELECT series_id, chapter, read, last_page, page_count, source, updated_at
             FROM chapter_progress ORDER BY series_id, CAST(chapter AS REAL)",
            |id, r| {
                let progress = SavedProgress {
                    chapter: r.get(1)?,
                    read: r.get(2)?,
                    last_page: r.get(3)?,
                    page_count: r.get(4)?,
                    source: r.get(5)?,
                    updated_at: r.get(6)?,
                };
                if let Some(&i) = at.get(&id) {
                    series[i].progress.push(progress);
                }
                Ok(())
            },
        )?;
        each(
            &tx,
            "SELECT series_id, source, manga_id, title, url FROM series_source
             ORDER BY series_id, source",
            |id, r| {
                let source = SavedSource {
                    source: r.get(1)?,
                    id: r.get(2)?,
                    title: r.get(3)?,
                    url: r.get(4)?,
                };
                if let Some(&i) = at.get(&id) {
                    series[i].sources.push(source);
                }
                Ok(())
            },
        )?;
        each(
            &tx,
            "SELECT series_id, chapter, title, published, found_at, source, source_chapter
             FROM series_chapter ORDER BY series_id, CAST(chapter AS REAL)",
            |id, r| {
                let chapter = SavedChapter {
                    chapter: r.get(1)?,
                    title: r.get(2)?,
                    published: r.get(3)?,
                    found_at: r.get(4)?,
                    source: r.get(5)?,
                    id: r.get(6)?,
                };
                if let Some(&i) = at.get(&id) {
                    series[i].chapters.push(chapter);
                }
                Ok(())
            },
        )?;
        each(
            &tx,
            "SELECT series_id, tracker, account, remote_id, title FROM track_link
             ORDER BY series_id, tracker, account",
            |id, r| {
                let link = SavedLink {
                    tracker: r.get(1)?,
                    account: r.get(2)?,
                    remote_id: r.get(3)?,
                    title: r.get(4)?,
                };
                if let Some(&i) = at.get(&id) {
                    series[i].links.push(link);
                }
                Ok(())
            },
        )?;
        each(
            &tx,
            "SELECT s.series_id, c.name FROM series_category s
             JOIN category c ON c.id = s.category_id ORDER BY c.position, c.id",
            |id, r| {
                let name = r.get(1)?;
                if let Some(&i) = at.get(&id) {
                    series[i].categories.push(name);
                }
                Ok(())
            },
        )?;
        let installed = self.plugin_sources()?;
        let mut repos = Vec::new();
        for repo in self.plugin_repos()? {
            let mut sources = Vec::new();
            let mut settings = BTreeMap::new();
            for source in installed.iter().filter(|s| s.repo_id == repo.id) {
                let set: BTreeMap<_, _> = self.plugin_settings(&source.id)?.into_iter().collect();
                if !set.is_empty() {
                    settings.insert(source.id.clone(), set);
                }
                sources.push(source.id.clone());
            }
            repos.push(SavedRepo {
                name: repo.name,
                location: repo.location,
                pubkey: repo.pubkey,
                sources,
                settings: Some(settings),
            });
        }
        Ok(Library {
            series,
            repos,
            categories: Some(self.save_categories()?),
        })
    }

    fn save_categories(&self) -> anyhow::Result<SavedCategories> {
        let all = self.categories()?;
        let named = |id| all.iter().find(|c| c.id == id).map(|c| c.name.clone());
        Ok(SavedCategories {
            new_series: match self.new_series()? {
                NewSeries::Ask => SavedNewSeries::Ask,
                NewSeries::Uncategorized => SavedNewSeries::Uncategorized,
                NewSeries::Category(id) => {
                    named(id).map_or(SavedNewSeries::Ask, SavedNewSeries::Category)
                }
            },
            names: all.into_iter().map(|c| c.name).collect(),
        })
    }

    /// Whether the user picked where new series go, or set anything for a source.
    pub fn has_settings(&self) -> anyhow::Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM new_series_category)
                 OR EXISTS (SELECT 1 FROM plugin_setting)",
            [],
            |r| r.get(0),
        )?)
    }

    /// The primary key of every series, by its id here.
    pub fn series_keys(&self) -> anyhow::Result<HashMap<i64, String>> {
        let mut stmt = self.conn.prepare("SELECT id, key FROM series")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Puts `library`'s series and categories back, and the settings of sources that are here,
    /// in a transaction that ends with [`Restore::commit`]. Adding repos and installing
    /// sources is left to the plugin store, which checks what it installs. Where a series is on disk is only taken from the backup inside `roots`,
    /// this hon's own folders.
    ///
    /// Every series it changes is held back from the trackers until it's read here.
    pub fn restore_library(
        &self,
        library: &Library,
        mode: Mode,
        settings: Settings,
        roots: &[PathBuf],
    ) -> anyhow::Result<Restore<'_>> {
        // Immediate, so another hon's write can't come between what's read and written here.
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
            .context("another hon is using the library")?;
        // New series get ids never used before: an id a hon still holds must not come to
        // mean another series.
        let mut next: i64 =
            tx.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM series", [], |r| {
                r.get(0)
            })?;
        let mut ids = HashMap::new();
        let mut used = HashSet::new();
        let mut found = Vec::new();
        for s in &library.series {
            let id = self.find_series(&s.keys())?;
            // Two series there can be one here. A merge puts them together; a replace keeps
            // them apart, as the backup has them.
            found.push(id.filter(|&id| used.insert(id) || mode == Mode::Merge));
        }
        let mut in_categories: Vec<(i64, i64)> = Vec::new();
        if mode == Mode::Replace {
            if library.categories.is_none() {
                let mut stmt = tx.prepare("SELECT series_id, category_id FROM series_category")?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                in_categories = rows.collect::<Result<_, _>>()?;
            }
            tx.execute_batch(
                "DELETE FROM series_category; DELETE FROM track_hold; DELETE FROM track_queue; DELETE FROM track_link;
                 DELETE FROM series_chapter; DELETE FROM series_source; DELETE FROM library;
                 DELETE FROM chapter_progress; DELETE FROM series_alias; DELETE FROM series;",
            )?;
        }
        for (s, found) in library.series.iter().zip(found) {
            let id = found.unwrap_or_else(|| {
                next += 1;
                next - 1
            });
            if found.is_none() || mode == Mode::Replace {
                tx.execute(
                    "INSERT INTO series (id, key, title) VALUES (?1, ?2, ?3)",
                    params![id, s.key, s.title],
                )?;
            }
            let changed = self.restore_series(id, s, roots)?;
            if changed || mode == Mode::Replace {
                tx.execute(
                    "INSERT OR IGNORE INTO track_hold (series_id) VALUES (?1)",
                    [id],
                )?;
            }
            ids.insert(s.key.clone(), id);
        }
        // A backup that knows nothing of categories leaves the series here in theirs.
        for (series, category) in in_categories.iter().filter(|(id, _)| used.contains(id)) {
            put_in(&tx, *series, *category)?;
        }
        if let Some(saved) = &library.categories {
            self.restore_categories(saved, &library.series, &ids, mode, settings)?;
        }
        self.restore_source_settings(&library.repos, mode, settings)?;
        Ok(Restore { tx, ids })
    }

    /// A merge adds the backup's categories after the ones here, and its series to them. A
    /// replace leaves only the backup's, in its order.
    fn restore_categories(
        &self,
        saved: &SavedCategories,
        series: &[SavedSeries],
        ids: &HashMap<String, i64>,
        mode: Mode,
        settings: Settings,
    ) -> anyhow::Result<()> {
        let here = self.categories()?;
        let unset = here.is_empty() && self.new_series()? == NewSeries::Ask;
        // As with series, an id never comes to mean another category.
        let mut next = here.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        let mut known: HashMap<String, i64> =
            here.iter().map(|c| (c.name.to_lowercase(), c.id)).collect();
        if mode == Mode::Replace {
            let kept: HashSet<String> = saved.names.iter().map(|n| n.to_lowercase()).collect();
            for c in here
                .iter()
                .filter(|c| !kept.contains(&c.name.to_lowercase()))
            {
                self.delete_category(c.id)?;
            }
        }
        for (position, name) in saved.names.iter().enumerate() {
            match known.get(&name.to_lowercase()) {
                Some(id) if mode == Mode::Replace => {
                    self.conn.execute(
                        "UPDATE category SET name = ?2, position = ?3 WHERE id = ?1",
                        params![id, name, position as i64],
                    )?;
                }
                Some(_) => {}
                None => {
                    let last: i64 = self.conn.query_row(
                        "SELECT COALESCE(MAX(position), -1) FROM category",
                        [],
                        |r| r.get(0),
                    )?;
                    let position = match mode {
                        Mode::Replace => position as i64,
                        Mode::Merge => last + 1,
                    };
                    self.conn.execute(
                        "INSERT INTO category (id, name, position) VALUES (?1, ?2, ?3)",
                        params![next, name, position],
                    )?;
                    known.insert(name.to_lowercase(), next);
                    next += 1;
                }
            }
        }
        for s in series {
            for name in &s.categories {
                if let (Some(series), Some(category)) =
                    (ids.get(&s.key), known.get(&name.to_lowercase()))
                {
                    put_in(&self.conn, *series, *category)?;
                }
            }
        }
        if settings.takes(mode, unset) {
            self.set_new_series(match &saved.new_series {
                SavedNewSeries::Ask => NewSeries::Ask,
                SavedNewSeries::Uncategorized => NewSeries::Uncategorized,
                SavedNewSeries::Category(name) => known
                    .get(&name.to_lowercase())
                    .map_or(NewSeries::Ask, |&id| NewSeries::Category(id)),
            })?;
        }
        Ok(())
    }

    /// Restores the settings of the sources that are here already, from the same repo. Ones
    /// installed later get theirs then, from the plugin store.
    fn restore_source_settings(
        &self,
        repos: &[SavedRepo],
        mode: Mode,
        settings: Settings,
    ) -> anyhow::Result<()> {
        let here = self.plugin_repos()?;
        let installed = self.plugin_sources()?;
        for saved in repos {
            let Some(theirs) = &saved.settings else {
                continue;
            };
            let Some(repo) = here
                .iter()
                .find(|r| r.location == saved.location && r.pubkey == saved.pubkey)
            else {
                continue;
            };
            let both = installed
                .iter()
                .filter(|s| s.repo_id == repo.id && saved.sources.contains(&s.id));
            for source in both {
                let ours = self.plugin_settings(&source.id)?;
                if !settings.takes(mode, ours.is_empty()) {
                    continue;
                }
                for setting in ours.keys() {
                    self.set_plugin_setting(&source.id, setting, None)?;
                }
                for (setting, value) in theirs.get(&source.id).into_iter().flatten() {
                    self.set_plugin_setting(&source.id, setting, Some(value))?;
                }
            }
        }
        Ok(())
    }

    /// Adds what the backup knows of a series to the one with library id `id`. Returns
    /// whether that's news to a tracker: chapters read, a link, or a place in the library.
    fn restore_series(&self, id: i64, s: &SavedSeries, roots: &[PathBuf]) -> anyhow::Result<bool> {
        let run = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> anyhow::Result<bool> {
            Ok(self.conn.prepare_cached(sql)?.execute(params)? > 0)
        };
        for key in s.keys() {
            run(
                "INSERT OR IGNORE INTO series_alias (key, series_id) VALUES (?1, ?2)",
                &[&key, &id],
            )?;
        }
        let mut changed = false;
        if let Some(at) = s.added_at {
            changed |= run(
                "INSERT OR IGNORE INTO library (series_id, added_at) VALUES (?1, ?2)",
                &[&id, &at],
            )?;
        }
        for link in &s.links {
            changed |= run(
                "INSERT OR IGNORE INTO track_link (series_id, tracker, account, remote_id, title)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                &[
                    &id,
                    &link.tracker,
                    &link.account,
                    &link.remote_id,
                    &link.title,
                ],
            )?;
        }
        let here = self.progress(id)?;
        for theirs in &s.progress {
            let chapter = ChapterNo::parse(&theirs.chapter)
                .with_context(|| format!("{:?} is not a chapter number", theirs.chapter))?;
            let ours = here.get(&chapter);
            let p = merged(ours, theirs);
            if ours == Some(&p) {
                continue;
            }
            changed |= p.read && !ours.is_some_and(|o| o.read);
            run(
                "INSERT OR REPLACE INTO chapter_progress
                   (series_id, chapter, read, last_page, page_count, source, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                &[
                    &id,
                    &chapter.to_string(),
                    &p.read,
                    &p.last_page,
                    &p.page_count,
                    &p.source,
                    &p.updated_at,
                ],
            )?;
        }
        let here = |source: &str, path: &str| source != local::SLUG || within(roots, path);
        for m in s.sources.iter().filter(|m| here(&m.source, &m.id)) {
            run(
                "INSERT OR IGNORE INTO series_source (series_id, source, manga_id, title, url)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                &[&id, &m.source, &m.id, &m.title, &m.url],
            )?;
        }
        for c in s.chapters.iter().filter(|c| here(&c.source, &c.id)) {
            run(
                "INSERT OR IGNORE INTO series_chapter
                   (series_id, chapter, title, published, found_at, source, source_chapter)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                &[
                    &id,
                    &c.chapter,
                    &c.title,
                    &c.published,
                    &c.found_at,
                    &c.source,
                    &c.id,
                ],
            )?;
        }
        Ok(changed)
    }
}

fn put_in(conn: &Connection, series: i64, category: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO series_category (series_id, category_id) VALUES (?1, ?2)",
        [series, category],
    )?;
    Ok(())
}

/// Runs `row` for every row of `sql`, whose first column is a series id.
fn each(
    tx: &Transaction<'_>,
    sql: &str,
    mut row: impl FnMut(i64, &rusqlite::Row<'_>) -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare(sql)?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        row(r.get(0)?, r)?;
    }
    Ok(())
}

/// A chapter read on either side is read. The saved page is the one saved last.
fn merged(ours: Option<&Progress>, theirs: &SavedProgress) -> Progress {
    let theirs = Progress {
        read: theirs.read,
        last_page: theirs.last_page,
        page_count: theirs.page_count,
        source: theirs.source.clone(),
        updated_at: theirs.updated_at,
    };
    let Some(ours) = ours else {
        return theirs;
    };
    let page = match (ours.last_page, theirs.last_page) {
        (None, Some(_)) => &theirs,
        (Some(_), Some(_)) if theirs.updated_at > ours.updated_at => &theirs,
        _ => ours,
    };
    Progress {
        read: ours.read || theirs.read,
        last_page: page.last_page,
        page_count: page.page_count,
        source: page.source.clone(),
        updated_at: ours.updated_at.max(theirs.updated_at),
    }
}

/// Whether `path` is in one of `roots` and there. Its spelling is checked first, so a
/// backup can't have hon look at files, or network shares, elsewhere.
fn within(roots: &[PathBuf], path: &str) -> bool {
    let path = Path::new(path);
    path.components().all(|c| c != Component::ParentDir)
        && roots.iter().any(|root| path.starts_with(root))
        && path.exists()
}

#[cfg(test)]
mod tests;
