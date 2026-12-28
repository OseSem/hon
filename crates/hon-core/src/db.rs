use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{ChapterNo, ChapterRef, Kind, MangaRef, SourceId};

mod backup;
mod categories;

pub use backup::{Ids, Mode, Restore, Settings};
pub(crate) use categories::tidy;
pub use categories::{Category, NewSeries};

const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE series (id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, title TEXT NOT NULL);
    CREATE TABLE chapter_progress (
      series_id INTEGER NOT NULL REFERENCES series(id),
      chapter TEXT NOT NULL,
      read INTEGER NOT NULL DEFAULT 0,
      last_page INTEGER, page_count INTEGER, source TEXT,
      updated_at INTEGER NOT NULL,
      PRIMARY KEY (series_id, chapter));
",
    // Every normalized title a series has been found under, so sources that title it
    // differently still find the same series.
    "
    CREATE TABLE series_alias (
      key TEXT PRIMARY KEY,
      series_id INTEGER NOT NULL REFERENCES series(id));
    INSERT INTO series_alias (key, series_id) SELECT key, id FROM series;
",
];

/// Source plugin repos, the plugins installed from them and the libs they share. Not a
/// migration: hon 0.1.0 refuses a database whose `user_version` is past its own 2, and adding
/// tables leaves the database readable to it, so going back stays possible.
const PLUGIN_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS plugin_repo (
      id INTEGER PRIMARY KEY, location TEXT NOT NULL UNIQUE, kind TEXT NOT NULL,
      pubkey TEXT NOT NULL, name TEXT NOT NULL, index_json TEXT NOT NULL, fetched_at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS plugin_source (
      id TEXT PRIMARY KEY, repo_id INTEGER NOT NULL REFERENCES plugin_repo(id) ON DELETE CASCADE,
      name TEXT NOT NULL, version INTEGER NOT NULL, lang TEXT NOT NULL, nsfw INTEGER NOT NULL,
      file TEXT NOT NULL, sha256 TEXT NOT NULL, removed_from_repo INTEGER NOT NULL DEFAULT 0);
    CREATE TABLE IF NOT EXISTS plugin_lib (
      repo_id INTEGER NOT NULL REFERENCES plugin_repo(id) ON DELETE CASCADE,
      name TEXT NOT NULL, sha256 TEXT NOT NULL, PRIMARY KEY (repo_id, name));
";

/// The values set for installed plugins' settings, as text: an option's id, or `on`/`off`. Only
/// what the user changed has a row. They go with the plugin, and an update keeps them. Not a
/// migration, for the same reason as `PLUGIN_TABLES`.
const PLUGIN_SETTING_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS plugin_setting (
      source_id TEXT NOT NULL REFERENCES plugin_source(id) ON DELETE CASCADE,
      setting TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY (source_id, setting));
";

/// Which tracker entry each series is linked to and the progress waiting to be sent there.
/// Not a migration, for the same reason as `PLUGIN_TABLES`. Rows belong to one tracker account:
/// another account's links and queue are never used.
const TRACK_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS track_link (
      series_id INTEGER NOT NULL REFERENCES series(id), tracker TEXT NOT NULL,
      account TEXT NOT NULL, remote_id INTEGER, title TEXT, synced INTEGER,
      PRIMARY KEY (series_id, tracker, account));
    CREATE TABLE IF NOT EXISTS track_queue (
      series_id INTEGER NOT NULL REFERENCES series(id), tracker TEXT NOT NULL,
      account TEXT NOT NULL, progress INTEGER NOT NULL, queued_at INTEGER NOT NULL,
      PRIMARY KEY (series_id, tracker, account));
";

/// Series a restore changed: nothing about them is sent to a tracker until a chapter of
/// theirs is read here. Not a migration, for the same reason as `PLUGIN_TABLES`.
const HOLD_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS track_hold (series_id INTEGER PRIMARY KEY REFERENCES series(id));
";

/// Where each series was found: its entry on each source, so opening it again fetches
/// those entries' chapters instead of searching every source. Not a migration, for the same
/// reason as `PLUGIN_TABLES`.
const SOURCE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS series_source (
      series_id INTEGER NOT NULL REFERENCES series(id), source TEXT NOT NULL,
      manga_id TEXT NOT NULL, title TEXT NOT NULL, url TEXT NOT NULL,
      PRIMARY KEY (series_id, source));
";

/// The series added to the library, as Mihon's library is: only what's added, reading alone
/// doesn't. Not a migration, for the same reason as `PLUGIN_TABLES`.
const LIBRARY_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS library (
      series_id INTEGER PRIMARY KEY REFERENCES series(id), added_at INTEGER NOT NULL);
";

/// Every chapter the sources listed for a series, and when hon first saw it, for unread
/// counts and the chapters new since the last check. `found_at` is `NULL` for chapters that
/// aren't new: the series' first listing, and ones older than the newest known then. Not a
/// migration, for the same reason as `PLUGIN_TABLES`.
const CHAPTER_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS series_chapter (
      series_id INTEGER NOT NULL REFERENCES series(id), chapter TEXT NOT NULL,
      title TEXT, published INTEGER, found_at INTEGER,
      source TEXT NOT NULL, source_chapter TEXT NOT NULL,
      PRIMARY KEY (series_id, chapter));
    -- The new chapters, which Updates lists newest first, without reading every chapter.
    CREATE INDEX IF NOT EXISTS series_chapter_found ON series_chapter(found_at)
      WHERE found_at IS NOT NULL;
";

/// A chapter that turned up after its library series was first listed.
#[derive(Clone, Debug, PartialEq)]
pub struct NewChapter {
    pub series: Series,
    pub chapter: ChapterNo,
    pub title: Option<String>,
    /// The slug of the source that listed it first, and its id there.
    pub source: String,
    pub source_chapter: String,
    /// Unix seconds of when hon first saw it.
    pub found_at: i64,
    pub read: bool,
}

/// A series' entry on a source, as `Db::series_sources` returns it.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceEntry {
    /// The source's slug.
    pub source: String,
    pub id: String,
    pub title: String,
    pub url: String,
}

/// The database novels are kept in, beside the manga one: the same tables in a file of their
/// own. A novel and the manga made from it share a title, which is what a series is found by,
/// and an older hon can't read a chapter with a volume.
pub fn novels_file(manga: &Path) -> PathBuf {
    manga.with_file_name("novels.db")
}

/// Novels' ids start here, far past any the manga database hands out, so an id alone says
/// which of the two files a series is in.
const FIRST_NOVEL: i64 = 1 << 40;

/// Whether the series with the id `series` is a manga or a novel.
pub fn kind_of(series: i64) -> Kind {
    if series >= FIRST_NOVEL {
        Kind::Novel
    } else {
        Kind::Manga
    }
}

/// SQL that sorts the chapter column `col` as `ChapterNo` does, last chapter first.
fn last_first(col: &str) -> String {
    format!(
        "CASE WHEN instr({col}, ':') THEN CAST({col} AS REAL) ELSE 9e999 END DESC,
         CAST(substr({col}, instr({col}, ':') + 1) AS REAL) DESC"
    )
}

/// Manga, the plugins and their repos are in one file, novels in another beside it. Series ids
/// don't overlap, so callers needn't know which file a series is in.
pub struct Db {
    conn: Connection,
    novels: Connection,
    /// The last unread counts, and the database's state they were counted in.
    unread: RefCell<Option<(State, HashMap<i64, u32>)>>,
    /// The same for the library.
    library: RefCell<Option<(State, Vec<LibraryEntry>)>>,
}

/// For each file, the rows this connection has changed, and `PRAGMA data_version`, which moves
/// when another connection commits.
type State = [(u64, u64); 2];

/// A series' answer to "which tracker entry is this?".
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// `None` when the user chose not to track the series.
    pub remote_id: Option<i64>,
    /// The entry's title, as the tracker showed it.
    pub title: Option<String>,
    /// The tracker's number as hon last saw or sent it.
    pub synced: Option<u32>,
}

/// Progress waiting to be sent to a tracker.
#[derive(Clone, Debug, PartialEq)]
pub struct Queued {
    pub series_id: i64,
    pub progress: u32,
    /// Where the series is linked now; `None` when it no longer is.
    pub remote_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub id: i64,
    /// The title the series was first opened under; download folders are named after it.
    pub title: String,
}

impl Series {
    pub fn kind(&self) -> Kind {
        kind_of(self.id)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub read: bool,
    pub last_page: Option<u32>,
    pub page_count: Option<u32>,
    /// The slug of the source the page was saved on.
    pub source: Option<String>,
    /// Unix seconds of the last change.
    pub updated_at: i64,
}

impl Progress {
    /// How far into the chapter reading got, 0 to 100. A novel shows this for its pages.
    pub fn percent(&self) -> u32 {
        match (self.read, self.last_page, self.page_count) {
            (true, ..) => 100,
            (false, Some(at), Some(of)) if of > 0 => (at * 100 / of).min(99),
            _ => 0,
        }
    }
}

/// A series in the library: one with any reading progress, and where reading last was.
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryEntry {
    pub series: Series,
    /// The chapter changed most recently and its progress.
    pub chapter: ChapterNo,
    pub progress: Progress,
    /// How many of its chapters are marked read.
    pub read: u32,
}

/// A source plugin repo the user added.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginRepo {
    pub id: i64,
    /// The index URL, the absolute folder path, or `git:<url>`.
    pub location: String,
    /// `https`, `dir` or `git`.
    pub kind: String,
    /// The pinned minisign key, base64.
    pub pubkey: String,
    pub name: String,
    /// The last verified index, re-serialized.
    pub index_json: String,
}

/// An installed source plugin.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginRow {
    pub id: String,
    pub repo_id: i64,
    pub name: String,
    pub version: u32,
    pub lang: String,
    pub nsfw: bool,
    /// Its path in the repo, as the index gave it.
    pub file: String,
    pub sha256: String,
    pub removed_from_repo: bool,
}

impl Db {
    pub fn open(path: &Path) -> anyhow::Result<Db> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let open = |path: &Path| {
            Connection::open(path).with_context(|| format!("opening {}", path.display()))
        };
        Db::with(open(path)?, open(&novels_file(path))?)
    }

    pub fn open_in_memory() -> anyhow::Result<Db> {
        Db::with(Connection::open_in_memory()?, Connection::open_in_memory()?)
    }

    fn with(manga: Connection, novels: Connection) -> anyhow::Result<Db> {
        let (manga, novels) = (Db::init(manga)?, Db::init(novels)?);
        manga.execute_batch(categories::CATEGORY_TABLES)?;
        novels.execute_batch(categories::NOVEL_CATEGORY_TABLE)?;
        Ok(Db {
            conn: manga,
            novels,
            unread: RefCell::default(),
            library: RefCell::default(),
        })
    }

    fn init(mut conn: Connection) -> anyhow::Result<Connection> {
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
        let version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version as usize > MIGRATIONS.len() {
            bail!("this database was created by a newer version of hon");
        }
        for (sql, v) in MIGRATIONS.iter().zip(1u32..).skip(version as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", v)?;
            tx.commit()?;
        }
        conn.execute_batch(PLUGIN_TABLES)?;
        conn.execute_batch(PLUGIN_SETTING_TABLE)?;
        conn.execute_batch(TRACK_TABLES)?;
        conn.execute_batch(HOLD_TABLE)?;
        conn.execute_batch(SOURCE_TABLES)?;
        conn.execute_batch(LIBRARY_TABLE)?;
        conn.execute_batch(CHAPTER_TABLE)?;
        Ok(conn)
    }

    fn of(&self, kind: Kind) -> &Connection {
        match kind {
            Kind::Manga => &self.conn,
            Kind::Novel => &self.novels,
        }
    }

    /// The file the series with the id `series` is in.
    fn at(&self, series: i64) -> &Connection {
        self.of(kind_of(series))
    }

    fn both(&self) -> [&Connection; 2] {
        [&self.conn, &self.novels]
    }

    /// The manga any of `keys` names, learning the keys it didn't have yet; else a new
    /// series titled `title` under all of them. `keys[0]` is the primary key.
    pub fn series(&self, keys: &[String], title: &str) -> anyhow::Result<Series> {
        self.series_of(Kind::Manga, keys, title)
    }

    /// [`Db::series`], for a series of `kind`: a novel and a manga may share every key.
    pub fn series_of(&self, kind: Kind, keys: &[String], title: &str) -> anyhow::Result<Series> {
        let Some(primary) = keys.first() else {
            bail!("a series needs at least one key");
        };
        let tx = self.of(kind).unchecked_transaction()?;
        let mut found = None;
        for key in keys {
            found = tx
                .query_row(
                    "SELECT series_id FROM series_alias WHERE key = ?1",
                    [key],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?;
            if found.is_some() {
                break;
            }
        }
        let first = match kind {
            Kind::Manga => 1,
            Kind::Novel => FIRST_NOVEL,
        };
        let id = match found {
            Some(id) => id,
            None => tx.query_row(
                "INSERT INTO series (id, key, title)
                 VALUES ((SELECT MAX(?3, COALESCE(MAX(id), 0) + 1) FROM series), ?1, ?2)
                 RETURNING id",
                params![primary, title, first],
                |r| r.get(0),
            )?,
        };
        for key in keys {
            tx.execute(
                "INSERT OR IGNORE INTO series_alias (key, series_id) VALUES (?1, ?2)",
                params![key, id],
            )?;
        }
        let title = tx.query_row("SELECT title FROM series WHERE id = ?1", [id], |r| r.get(0))?;
        tx.commit()?;
        Ok(Series { id, title })
    }

    /// The manga one of `keys` names, without adding it or learning new keys.
    pub fn find_series(&self, keys: &[String]) -> anyhow::Result<Option<i64>> {
        self.find_series_of(Kind::Manga, keys)
    }

    pub fn find_series_of(&self, kind: Kind, keys: &[String]) -> anyhow::Result<Option<i64>> {
        for key in keys {
            let found = self
                .of(kind)
                .query_row(
                    "SELECT series_id FROM series_alias WHERE key = ?1",
                    [key],
                    |r| r.get(0),
                )
                .optional()?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// The series with library id `id`, if there is one.
    pub fn series_by_id(&self, id: i64) -> anyhow::Result<Option<Series>> {
        Ok(self
            .at(id)
            .query_row("SELECT id, title FROM series WHERE id = ?1", [id], |r| {
                Ok(Series {
                    id: r.get(0)?,
                    title: r.get(1)?,
                })
            })
            .optional()?)
    }

    /// Remembers where `series` was found. An entry for a source already remembered is
    /// replaced; other sources' entries are kept.
    pub fn set_series_sources(&self, series: i64, found: &[MangaRef]) -> anyhow::Result<()> {
        let tx = self.at(series).unchecked_transaction()?;
        for m in found {
            tx.execute(
                "INSERT OR REPLACE INTO series_source (series_id, source, manga_id, title, url)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![series, m.source.slug(), m.id, m.title, m.url],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Where `series` was found before, by source slug.
    pub fn series_sources(&self, series: i64) -> anyhow::Result<Vec<SourceEntry>> {
        let mut stmt = self.at(series).prepare(
            "SELECT source, manga_id, title, url FROM series_source
             WHERE series_id = ?1 ORDER BY source",
        )?;
        let rows = stmt.query_map([series], |r| {
            Ok(SourceEntry {
                source: r.get(0)?,
                id: r.get(1)?,
                title: r.get(2)?,
                url: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Adds `series` to the library; adding it again changes nothing.
    pub fn add_to_library(&self, series: i64) -> anyhow::Result<()> {
        self.at(series).execute(
            "INSERT OR IGNORE INTO library (series_id, added_at) VALUES (?1, ?2)",
            params![series, now()],
        )?;
        Ok(())
    }

    /// Takes `series` out of the library. Its reading progress stays, and its categories
    /// wait for it to come back.
    pub fn remove_from_library(&self, series: i64) -> anyhow::Result<()> {
        self.at(series)
            .execute("DELETE FROM library WHERE series_id = ?1", [series])?;
        Ok(())
    }

    /// The series in the library, most recently added first.
    pub fn library_series(&self) -> anyhow::Result<Vec<Series>> {
        let mut added: Vec<(i64, Series)> = Vec::new();
        for conn in self.both() {
            let mut stmt = conn.prepare(
                "SELECT s.id, s.title, l.added_at FROM library l JOIN series s ON s.id = l.series_id
                 ORDER BY l.added_at DESC, s.id DESC",
            )?;
            let rows = stmt.query_map([], |r| {
                let series = Series {
                    id: r.get(0)?,
                    title: r.get(1)?,
                };
                Ok((r.get(2)?, series))
            })?;
            for row in rows {
                added.push(row?);
            }
        }
        added.sort_by_key(|(at, _)| Reverse(*at));
        Ok(added.into_iter().map(|(_, series)| series).collect())
    }

    /// Every series with reading progress, most recently read first: what was read, whether
    /// or not it's in the library.
    pub fn library(&self) -> anyhow::Result<Vec<LibraryEntry>> {
        let state = self.state()?;
        if let Some((at, library)) = &*self.library.borrow()
            && *at == state
        {
            return Ok(library.clone());
        }
        let mut library = Db::read_library(&self.conn)?;
        library.extend(Db::read_library(&self.novels)?);
        library.sort_by_key(|e| Reverse(e.progress.updated_at));
        *self.library.borrow_mut() = Some((state, library.clone()));
        Ok(library)
    }

    fn read_library(conn: &Connection) -> anyhow::Result<Vec<LibraryEntry>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT s.id, s.title, c.chapter, c.read, c.last_page, c.page_count, c.source,
                    c.updated_at,
                    (SELECT COUNT(*) FROM chapter_progress r WHERE r.series_id = s.id AND r.read)
             FROM series s JOIN chapter_progress c ON c.series_id = s.id
             WHERE c.rowid = (SELECT m.rowid FROM chapter_progress m WHERE m.series_id = s.id
                              ORDER BY m.updated_at DESC, {}
                              LIMIT 1)
             ORDER BY c.updated_at DESC, s.id DESC",
            last_first("m.chapter")
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok((
                Series {
                    id: r.get(0)?,
                    title: r.get(1)?,
                },
                r.get::<_, String>(2)?,
                Progress {
                    read: r.get(3)?,
                    last_page: r.get(4)?,
                    page_count: r.get(5)?,
                    source: r.get(6)?,
                    updated_at: r.get(7)?,
                },
                r.get::<_, u32>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (series, chapter, progress, read) = row?;
            let chapter = ChapterNo::parse_key(&chapter)
                .ok_or_else(|| anyhow!("invalid chapter number in database: {chapter:?}"))?;
            out.push(LibraryEntry {
                series,
                chapter,
                progress,
                read,
            });
        }
        Ok(out)
    }

    /// Remembers the chapters a source listed for `series`, and returns how many are new. A
    /// chapter is new when the series was listed before and the chapter comes after every
    /// chapter known then, so a series' first listing, or a source added later that fills
    /// gaps, doesn't count. A chapter several sources list keeps the first one's entry.
    pub fn record_chapters(&self, series: i64, chapters: &[ChapterRef]) -> anyhow::Result<usize> {
        let tx = self.at(series).unchecked_transaction()?;
        let latest = {
            let mut stmt = tx.prepare("SELECT chapter FROM series_chapter WHERE series_id = ?1")?;
            let known = stmt.query_map([series], |r| r.get::<_, String>(0))?;
            let mut latest = None;
            for chapter in known {
                latest = latest.max(ChapterNo::parse_key(&chapter?));
            }
            latest
        };
        let now = now();
        let mut new = 0;
        for ch in chapters {
            let found_at = latest.filter(|&l| ch.number > l).map(|_| now);
            let added = tx.execute(
                "INSERT OR IGNORE INTO series_chapter
                   (series_id, chapter, title, published, found_at, source, source_chapter)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    series,
                    ch.number.to_string(),
                    ch.title,
                    ch.published.map(|t| t.as_second()),
                    found_at,
                    ch.source.slug(),
                    ch.id,
                ],
            )?;
            if added > 0 && found_at.is_some() {
                new += 1;
            }
        }
        tx.commit()?;
        Ok(new)
    }

    /// How many listed chapters of each series aren't read, by series id. A series never
    /// listed isn't in it.
    pub fn unread_counts(&self) -> anyhow::Result<HashMap<i64, u32>> {
        // Counting reads every chapter, milliseconds in a big library, and the GUI asks on
        // every screen change, as it does for the library.
        let state = self.state()?;
        if let Some((at, counts)) = &*self.unread.borrow()
            && *at == state
        {
            return Ok(counts.clone());
        }
        let mut counts = Db::count_unread(&self.conn)?;
        counts.extend(Db::count_unread(&self.novels)?);
        *self.unread.borrow_mut() = Some((state, counts.clone()));
        Ok(counts)
    }

    /// Where the database is: rows this connection changed and commits by others (another
    /// hon) both move it.
    fn state(&self) -> anyhow::Result<State> {
        let state = |conn: &Connection| -> anyhow::Result<(u64, u64)> {
            let others: i64 = conn.query_row("PRAGMA data_version", [], |r| r.get(0))?;
            Ok((conn.total_changes(), others as u64))
        };
        Ok([state(&self.conn)?, state(&self.novels)?])
    }

    fn count_unread(conn: &Connection) -> anyhow::Result<HashMap<i64, u32>> {
        let mut stmt = conn.prepare(
            "SELECT c.series_id, SUM(CASE WHEN COALESCE(p.read, 0) THEN 0 ELSE 1 END)
             FROM series_chapter c
             LEFT JOIN chapter_progress p ON p.series_id = c.series_id AND p.chapter = c.chapter
             GROUP BY c.series_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The newest `limit` chapters found after their library series was first listed,
    /// most recently found first.
    pub fn new_chapters(&self, limit: usize) -> anyhow::Result<Vec<NewChapter>> {
        let mut new = Db::read_new_chapters(&self.conn, limit)?;
        new.extend(Db::read_new_chapters(&self.novels, limit)?);
        new.sort_by_key(|c| Reverse(c.found_at));
        new.truncate(limit);
        Ok(new)
    }

    fn read_new_chapters(conn: &Connection, limit: usize) -> anyhow::Result<Vec<NewChapter>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT s.id, s.title, c.chapter, c.title, c.found_at, COALESCE(p.read, 0),
                    c.source, c.source_chapter
             FROM series_chapter c
             JOIN library l ON l.series_id = c.series_id
             JOIN series s ON s.id = c.series_id
             LEFT JOIN chapter_progress p ON p.series_id = c.series_id AND p.chapter = c.chapter
             WHERE c.found_at IS NOT NULL
             ORDER BY c.found_at DESC, s.id DESC, {}
             LIMIT ?1",
            last_first("c.chapter")
        ))?;
        let rows = stmt.query_map([limit as i64], |r| {
            Ok((
                Series {
                    id: r.get(0)?,
                    title: r.get(1)?,
                },
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, bool>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (series, chapter, title, found_at, read, source, source_chapter) = row?;
            let chapter = ChapterNo::parse_key(&chapter)
                .ok_or_else(|| anyhow!("invalid chapter number in database: {chapter:?}"))?;
            out.push(NewChapter {
                series,
                chapter,
                title,
                source,
                source_chapter,
                found_at,
                read,
            });
        }
        Ok(out)
    }

    /// The chapters of `series` known so far: listed by a source, or read.
    pub fn known_chapters(&self, series: i64) -> anyhow::Result<Vec<ChapterNo>> {
        let mut stmt = self.at(series).prepare(
            "SELECT chapter FROM series_chapter WHERE series_id = ?1
             UNION SELECT chapter FROM chapter_progress WHERE series_id = ?1",
        )?;
        let rows = stmt.query_map([series], |r| r.get::<_, String>(0))?;
        let mut chapters = Vec::new();
        for row in rows {
            chapters.extend(ChapterNo::parse_key(&row?));
        }
        chapters.sort();
        Ok(chapters)
    }

    pub fn progress(&self, series: i64) -> anyhow::Result<HashMap<ChapterNo, Progress>> {
        let mut stmt = self.at(series).prepare(
            "SELECT chapter, read, last_page, page_count, source, updated_at
             FROM chapter_progress WHERE series_id = ?1",
        )?;
        let rows = stmt.query_map([series], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, Option<u32>>(2)?,
                r.get::<_, Option<u32>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (chapter, read, last_page, page_count, source, updated_at) = row?;
            let ch = ChapterNo::parse_key(&chapter)
                .ok_or_else(|| anyhow!("invalid chapter number in database: {chapter:?}"))?;
            out.insert(
                ch,
                Progress {
                    read,
                    last_page,
                    page_count,
                    source,
                    updated_at,
                },
            );
        }
        Ok(out)
    }

    pub fn save_page(
        &self,
        series: i64,
        ch: ChapterNo,
        source: &SourceId,
        page: u32,
        page_count: u32,
    ) -> anyhow::Result<()> {
        self.at(series).execute(
            "INSERT INTO chapter_progress (series_id, chapter, last_page, page_count, source, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (series_id, chapter) DO UPDATE SET
               last_page = excluded.last_page,
               page_count = excluded.page_count,
               source = excluded.source,
               updated_at = excluded.updated_at",
            params![series, ch.to_string(), page, page_count, source.slug(), now()],
        )?;
        Ok(())
    }

    /// Marks a chapter read or unread, as the user did. Reading one lets a restored series'
    /// progress go to the tracker again.
    pub fn set_read(&self, series: i64, ch: ChapterNo, read: bool) -> anyhow::Result<()> {
        self.mark(series, ch, read)?;
        if read {
            self.at(series)
                .execute("DELETE FROM track_hold WHERE series_id = ?1", [series])?;
        }
        Ok(())
    }

    /// Whether a restore changed `series` and no chapter of it was read here since.
    pub fn tracking_held(&self, series: i64) -> anyhow::Result<bool> {
        Ok(self.at(series).query_row(
            "SELECT EXISTS (SELECT 1 FROM track_hold WHERE series_id = ?1)",
            [series],
            |r| r.get(0),
        )?)
    }

    fn mark(&self, series: i64, ch: ChapterNo, read: bool) -> anyhow::Result<()> {
        self.at(series).execute(
            "INSERT INTO chapter_progress (series_id, chapter, read, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (series_id, chapter) DO UPDATE SET
               read = excluded.read,
               last_page = CASE WHEN excluded.read THEN last_page ELSE NULL END,
               updated_at = excluded.updated_at",
            params![series, ch.to_string(), read, now()],
        )?;
        Ok(())
    }

    /// Marks every chapter of `chapters` read in one transaction, because the tracker says
    /// so: a restored series' own progress still waits.
    pub fn set_all_read(&self, series: i64, chapters: &[ChapterNo]) -> anyhow::Result<()> {
        let tx = self.at(series).unchecked_transaction()?;
        for &ch in chapters {
            self.mark(series, ch, true)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn link(&self, series: i64, tracker: &str, account: &str) -> anyhow::Result<Option<Link>> {
        Ok(self
            .at(series)
            .query_row(
                "SELECT remote_id, title, synced FROM track_link
                 WHERE series_id = ?1 AND tracker = ?2 AND account = ?3",
                params![series, tracker, account],
                |r| {
                    Ok(Link {
                        remote_id: r.get(0)?,
                        title: r.get(1)?,
                        synced: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// The series linked to tracker entry `remote_id`, the oldest when there are several.
    pub fn linked_series(
        &self,
        tracker: &str,
        account: &str,
        remote_id: i64,
    ) -> anyhow::Result<Option<i64>> {
        for conn in self.both() {
            let found = conn
                .query_row(
                    "SELECT series_id FROM track_link
                     WHERE tracker = ?1 AND account = ?2 AND remote_id = ?3
                     ORDER BY series_id LIMIT 1",
                    params![tracker, account, remote_id],
                    |r| r.get(0),
                )
                .optional()?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// Links the series to `remote_id`, or records that it isn't tracked (`None`). The
    /// tracker's number is unknown again.
    pub fn set_link(
        &self,
        series: i64,
        tracker: &str,
        account: &str,
        remote_id: Option<i64>,
        title: Option<&str>,
    ) -> anyhow::Result<()> {
        self.at(series).execute(
            "INSERT INTO track_link (series_id, tracker, account, remote_id, title)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (series_id, tracker, account) DO UPDATE SET
               remote_id = excluded.remote_id, title = excluded.title, synced = NULL",
            params![series, tracker, account, remote_id, title],
        )?;
        Ok(())
    }

    /// Records the tracker's number for the series' entry, when it's still linked to `remote_id`.
    pub fn set_synced(
        &self,
        series: i64,
        tracker: &str,
        account: &str,
        remote_id: i64,
        synced: u32,
    ) -> anyhow::Result<()> {
        self.at(series).execute(
            "UPDATE track_link SET synced = ?5
             WHERE series_id = ?1 AND tracker = ?2 AND account = ?3 AND remote_id = ?4",
            params![series, tracker, account, remote_id, synced],
        )?;
        Ok(())
    }

    /// Queues `progress` for the series, keeping a higher number already queued.
    pub fn queue_progress(
        &self,
        series: i64,
        tracker: &str,
        account: &str,
        progress: u32,
    ) -> anyhow::Result<()> {
        self.at(series).execute(
            "INSERT INTO track_queue (series_id, tracker, account, progress, queued_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (series_id, tracker, account) DO UPDATE SET
               progress = MAX(progress, excluded.progress), queued_at = excluded.queued_at",
            params![series, tracker, account, progress, now()],
        )?;
        Ok(())
    }

    /// Everything queued for the account, manga first and oldest first, with each series'
    /// current link.
    pub fn queued(&self, tracker: &str, account: &str) -> anyhow::Result<Vec<Queued>> {
        let mut queued = Vec::new();
        for conn in self.both() {
            let mut stmt = conn.prepare(
                "SELECT q.series_id, q.progress, l.remote_id
                 FROM track_queue q LEFT JOIN track_link l
                   ON l.series_id = q.series_id AND l.tracker = q.tracker AND l.account = q.account
                 WHERE q.tracker = ?1 AND q.account = ?2
                 ORDER BY q.queued_at, q.series_id",
            )?;
            let rows = stmt.query_map(params![tracker, account], |r| {
                Ok(Queued {
                    series_id: r.get(0)?,
                    progress: r.get(1)?,
                    remote_id: r.get(2)?,
                })
            })?;
            for row in rows {
                queued.push(row?);
            }
        }
        Ok(queued)
    }

    /// Takes the series off the queue, unless a number above `sent` was queued meanwhile.
    pub fn dequeue(
        &self,
        series: i64,
        tracker: &str,
        account: &str,
        sent: u32,
    ) -> anyhow::Result<()> {
        self.at(series).execute(
            "DELETE FROM track_queue
             WHERE series_id = ?1 AND tracker = ?2 AND account = ?3 AND progress <= ?4",
            params![series, tracker, account, sent],
        )?;
        Ok(())
    }

    /// Every plugin repo, in the order they were added.
    pub fn plugin_repos(&self) -> anyhow::Result<Vec<PluginRepo>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, location, kind, pubkey, name, index_json FROM plugin_repo ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(PluginRepo {
                id: r.get(0)?,
                location: r.get(1)?,
                kind: r.get(2)?,
                pubkey: r.get(3)?,
                name: r.get(4)?,
                index_json: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Adds a repo and returns its id.
    pub fn add_plugin_repo(
        &self,
        location: &str,
        kind: &str,
        pubkey: &str,
        name: &str,
        index_json: &str,
    ) -> anyhow::Result<i64> {
        Ok(self.conn.query_row(
            "INSERT INTO plugin_repo (location, kind, pubkey, name, index_json, fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING id",
            params![location, kind, pubkey, name, index_json, now()],
            |r| r.get(0),
        )?)
    }

    /// Removes a repo with its installed plugins and libs.
    pub fn remove_plugin_repo(&self, id: i64) -> anyhow::Result<()> {
        self.conn
            .execute("DELETE FROM plugin_repo WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Every installed plugin, sorted by id.
    pub fn plugin_sources(&self) -> anyhow::Result<Vec<PluginRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, repo_id, name, version, lang, nsfw, file, sha256, removed_from_repo
             FROM plugin_source ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(PluginRow {
                id: r.get(0)?,
                repo_id: r.get(1)?,
                name: r.get(2)?,
                version: r.get(3)?,
                lang: r.get(4)?,
                nsfw: r.get(5)?,
                file: r.get(6)?,
                sha256: r.get(7)?,
                removed_from_repo: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// A repo's libs: name to SHA-256.
    pub fn plugin_libs(&self, repo_id: i64) -> anyhow::Result<HashMap<String, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT name, sha256 FROM plugin_lib WHERE repo_id = ?1")?;
        let rows = stmt.query_map([repo_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forgets an installed plugin; false when it wasn't installed.
    pub fn remove_plugin_source(&self, id: &str) -> anyhow::Result<bool> {
        let n = self
            .conn
            .execute("DELETE FROM plugin_source WHERE id = ?1", [id])?;
        Ok(n > 0)
    }

    /// The saved settings of installed plugin `id`: setting to value.
    pub fn plugin_settings(&self, id: &str) -> anyhow::Result<HashMap<String, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT setting, value FROM plugin_setting WHERE source_id = ?1")?;
        let rows = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Saves a setting of installed plugin `id`, or with `None` forgets it, which leaves the
    /// plugin's default.
    pub fn set_plugin_setting(
        &self,
        id: &str,
        setting: &str,
        value: Option<&str>,
    ) -> anyhow::Result<()> {
        match value {
            Some(value) => self.conn.execute(
                "INSERT OR REPLACE INTO plugin_setting (source_id, setting, value)
                 VALUES (?1, ?2, ?3)",
                params![id, setting, value],
            )?,
            None => self.conn.execute(
                "DELETE FROM plugin_setting WHERE source_id = ?1 AND setting = ?2",
                params![id, setting],
            )?,
        };
        Ok(())
    }

    /// Records a sync of repo `repo_id` in one transaction: its name and index, its installed
    /// plugins (`sources`, inserted or updated) and its libs (replaced).
    pub fn sync_plugin_repo(
        &self,
        repo_id: i64,
        name: &str,
        index_json: &str,
        sources: &[PluginRow],
        libs: &[(String, String)],
    ) -> anyhow::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE plugin_repo SET name = ?2, index_json = ?3, fetched_at = ?4 WHERE id = ?1",
            params![repo_id, name, index_json, now()],
        )?;
        for s in sources {
            // The WHERE keeps a plugin from moving between repos: it updates nothing then.
            let n = tx.execute(
                "INSERT INTO plugin_source
                   (id, repo_id, name, version, lang, nsfw, file, sha256, removed_from_repo)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT (id) DO UPDATE SET
                   name = excluded.name, version = excluded.version, lang = excluded.lang,
                   nsfw = excluded.nsfw, file = excluded.file, sha256 = excluded.sha256,
                   removed_from_repo = excluded.removed_from_repo
                 WHERE plugin_source.repo_id = excluded.repo_id",
                params![
                    s.id,
                    repo_id,
                    s.name,
                    s.version,
                    s.lang,
                    s.nsfw,
                    s.file,
                    s.sha256,
                    s.removed_from_repo
                ],
            )?;
            if n == 0 {
                bail!("{} is installed from another repo", s.id);
            }
        }
        tx.execute("DELETE FROM plugin_lib WHERE repo_id = ?1", [repo_id])?;
        for (lib, sha256) in libs {
            tx.execute(
                "INSERT INTO plugin_lib (repo_id, name, sha256) VALUES (?1, ?2, ?3)",
                params![repo_id, lib, sha256],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

pub fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Where reading picks up among `chapters` (ascending, distinct): the most recently
/// touched chapter if it's unread, else the next one (or the last, when there's none
/// after it); the first chapter when nothing was touched yet.
pub fn resume_chapter(
    chapters: &[ChapterNo],
    progress: &HashMap<ChapterNo, Progress>,
) -> Option<ChapterNo> {
    let Some((&last, p)) = progress.iter().max_by_key(|(n, p)| (p.updated_at, **n)) else {
        return chapters.first().copied();
    };
    if !p.read && chapters.contains(&last) {
        return Some(last);
    }
    chapters
        .iter()
        .copied()
        .find(|&n| n > last)
        .or(chapters.last().copied())
}

/// 0-based page to resume at when opening a chapter on `source`.
pub fn resume_page(p: Option<&Progress>, source: &SourceId) -> u32 {
    match p {
        Some(p) if !p.read && p.source.as_deref() == Some(source.slug()) => {
            p.last_page.unwrap_or(0)
        }
        _ => 0,
    }
}

/// The paragraph to resume a novel's chapter of `count` paragraphs at. Unlike a page it holds
/// for every source: when another one splits the text differently, about as far in.
pub fn resume_paragraph(p: Option<&Progress>, count: usize) -> usize {
    let Some(p) = p.filter(|p| !p.read) else {
        return 0;
    };
    let (at, of) = (p.last_page.unwrap_or(0) as usize, p.page_count);
    let at = match of {
        Some(of) if of as usize != count && of > 0 => at * count / of as usize,
        _ => at,
    };
    at.min(count.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::test_ids::*;

    fn ch(s: &str) -> ChapterNo {
        ChapterNo::parse(s).unwrap()
    }

    fn keys(ks: &[&str]) -> Vec<String> {
        ks.iter().map(|k| k.to_string()).collect()
    }

    fn sid(db: &Db, key: &str) -> i64 {
        db.series(&keys(&[key]), &key.to_uppercase()).unwrap().id
    }

    #[test]
    fn a_paragraph_is_resumed_on_any_source() {
        let at = |read, last_page, page_count| Progress {
            read,
            last_page,
            page_count,
            source: Some("alpha".into()),
            updated_at: 0,
        };
        let half = at(false, Some(50), Some(100));
        assert_eq!(resume_paragraph(Some(&half), 100), 50);
        assert_eq!(resume_paragraph(Some(&half), 30), 15);
        assert_eq!(resume_paragraph(Some(&half), 0), 0);
        assert_eq!(half.percent(), 50);
        let last = at(false, Some(99), Some(100));
        assert_eq!(resume_paragraph(Some(&last), 100), 99);
        let read = at(true, Some(99), Some(100));
        assert_eq!(
            (resume_paragraph(Some(&read), 100), read.percent()),
            (0, 100)
        );
        assert_eq!(resume_paragraph(None, 10), 0);
        assert_eq!(at(false, None, None).percent(), 0);
    }

    #[test]
    fn series_are_found_by_id() {
        let db = Db::open_in_memory().unwrap();
        let made = db.series(&["title".into()], "Title").unwrap();
        assert_eq!(db.series_by_id(made.id).unwrap(), Some(made));
        assert_eq!(db.series_by_id(9999).unwrap(), None);
    }

    #[test]
    fn where_a_series_was_found_is_remembered_per_source() {
        let db = Db::open_in_memory().unwrap();
        let a = sid(&db, "a");
        let b = sid(&db, "b");
        let entry = |source: SourceId, id: &str| MangaRef {
            source,
            id: id.into(),
            title: "A".into(),
            alt_titles: vec!["ignored".into()],
            url: format!("https://x/{id}"),
        };
        assert!(db.series_sources(a).unwrap().is_empty());
        db.set_series_sources(a, &[entry(alpha(), "1"), entry(beta(), "2")])
            .unwrap();
        db.set_series_sources(a, &[entry(alpha(), "9")]).unwrap();
        db.set_series_sources(b, &[entry(alpha(), "5")]).unwrap();
        let found = db.series_sources(a).unwrap();
        let ids: Vec<(&str, &str)> = found
            .iter()
            .map(|e| (e.source.as_str(), e.id.as_str()))
            .collect();
        assert_eq!(
            ids,
            [("alpha", "9"), ("beta", "2")],
            "replaced, not dropped"
        );
        assert_eq!(found[0].url, "https://x/9");
    }

    #[test]
    fn chapters_with_volumes_keep_their_order() {
        let db = Db::open_in_memory().unwrap();
        let id = sid(&db, "overlord");
        db.add_to_library(id).unwrap();
        let key = |s: &str| ChapterNo::parse_key(s).unwrap();
        let listed = |keys: &[&str]| -> Vec<ChapterRef> {
            keys.iter()
                .map(|k| ChapterRef {
                    source: alpha(),
                    id: k.to_string(),
                    number: key(k),
                    title: None,
                    published: None,
                })
                .collect()
        };
        db.record_chapters(id, &listed(&["2:1", "2:12"])).unwrap();
        let new = db
            .record_chapters(id, &listed(&["1:30", "3:1", "3:2", "10:1", "1"]))
            .unwrap();
        assert_eq!(new, 4, "a volume before the last one isn't new");
        let found: Vec<String> = db
            .new_chapters(9)
            .unwrap()
            .iter()
            .map(|c| c.chapter.to_string())
            .collect();
        assert_eq!(found, ["1", "10:1", "3:2", "3:1"]);

        // Marked in one go, so the time can't tell which came last.
        db.set_all_read(id, &[key("3:2"), key("10:1"), key("2:12")])
            .unwrap();
        assert_eq!(db.library().unwrap()[0].chapter, key("10:1"));
        let progress = db.progress(id).unwrap();
        assert!(progress[&key("2:12")].read);
        assert!(!progress.contains_key(&key("12")));
    }

    #[test]
    fn novels_and_manga_of_one_title_stay_apart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hon.db");
        let db = Db::open(&file).unwrap();
        let k = keys(&["overlord"]);
        let manga = db.series(&k, "Overlord").unwrap();
        let novel = db.series_of(Kind::Novel, &k, "Overlord").unwrap();
        assert_eq!((manga.kind(), novel.kind()), (Kind::Manga, Kind::Novel));
        assert_eq!(db.find_series(&k).unwrap(), Some(manga.id));
        assert_eq!(db.find_series_of(Kind::Novel, &k).unwrap(), Some(novel.id));
        let other = db.series_of(Kind::Novel, &keys(&["86"]), "86").unwrap();
        assert_eq!(other.id, novel.id + 1);

        let at = ChapterNo::parse_key("3:7").unwrap();
        db.save_page(novel.id, at, &alpha(), 4, 9).unwrap();
        db.set_read(novel.id, at, true).unwrap();
        assert!(db.progress(manga.id).unwrap().is_empty());
        assert_eq!(db.progress(novel.id).unwrap()[&at].last_page, Some(4));
        // A row with a volume in the manga file would keep an older hon from opening it.
        assert!(Db::read_library(&db.conn).unwrap().is_empty());
        drop(db);

        let db = Db::open(&file).unwrap();
        assert_eq!(db.library().unwrap()[0].series, novel);
        assert_eq!(db.series_by_id(novel.id).unwrap(), Some(novel));
        assert_eq!(db.series_by_id(manga.id).unwrap(), Some(manga));
    }

    #[test]
    fn lists_hold_both_kinds_newest_first() {
        let db = Db::open_in_memory().unwrap();
        let novel = |name: &str| db.series_of(Kind::Novel, &keys(&[name]), name).unwrap().id;
        let (a, b, c) = (sid(&db, "a"), novel("b"), sid(&db, "c"));
        for (id, at) in [(a, 10), (b, 20), (c, 30)] {
            db.add_to_library(id).unwrap();
            db.record_chapters(id, &listed(&["1"])).unwrap();
            db.record_chapters(id, &listed(&["2", "3"])).unwrap();
            db.set_read(id, ch("1"), true).unwrap();
            db.set_link(id, "t", "me", Some(id), None).unwrap();
            db.queue_progress(id, "t", "me", 1).unwrap();
            for sql in [
                "UPDATE library SET added_at = ?1 WHERE series_id = ?2",
                "UPDATE chapter_progress SET updated_at = ?1 WHERE series_id = ?2",
                "UPDATE series_chapter SET found_at = ?1 WHERE series_id = ?2 AND found_at > 0",
            ] {
                db.at(id).execute(sql, params![at, id]).unwrap();
            }
        }
        let ids = |all: Vec<Series>| all.iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids(db.library_series().unwrap()), [c, b, a]);
        let read = db.library().unwrap();
        assert_eq!(ids(read.into_iter().map(|e| e.series).collect()), [c, b, a]);
        let new = db.new_chapters(3).unwrap();
        assert_eq!(ids(new.into_iter().map(|n| n.series).collect()), [c, c, b]);
        assert_eq!(
            db.unread_counts().unwrap(),
            HashMap::from([(a, 2), (b, 2), (c, 2)])
        );
        assert_eq!(db.queued("t", "me").unwrap().len(), 3);
        assert_eq!(db.linked_series("t", "me", b).unwrap(), Some(b));
        assert_eq!(db.known_chapters(b).unwrap(), [ch("1"), ch("2"), ch("3")]);
    }

    #[test]
    fn find_series_looks_up_without_adding() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.find_series(&keys(&["solo leveling"])).unwrap(), None);
        let id = db
            .series(
                &keys(&["na honjaman level up", "solo leveling"]),
                "Solo Leveling",
            )
            .unwrap()
            .id;
        assert_eq!(
            db.find_series(&keys(&["other", "solo leveling"])).unwrap(),
            Some(id)
        );
        assert_eq!(db.find_series(&keys(&["other"])).unwrap(), None);
        assert_eq!(
            db.series(&keys(&["other"]), "Other").unwrap().id,
            id + 1,
            "finding learned no keys"
        );
    }

    fn listed(numbers: &[&str]) -> Vec<ChapterRef> {
        numbers
            .iter()
            .map(|n| ChapterRef {
                source: alpha(),
                id: n.to_string(),
                number: ch(n),
                title: Some(format!("Title {n}")),
                published: None,
            })
            .collect()
    }

    #[test]
    fn only_chapters_after_the_first_listing_and_the_newest_known_are_new() {
        let db = Db::open_in_memory().unwrap();
        let a = sid(&db, "a");
        db.add_to_library(a).unwrap();
        assert_eq!(db.record_chapters(a, &listed(&["1", "2", "3"])).unwrap(), 0);
        assert!(db.new_chapters(10).unwrap().is_empty(), "first listing");
        // Listing the same chapters again, or one filling a gap, finds nothing new.
        assert_eq!(
            db.record_chapters(a, &listed(&["1", "2", "2.5", "3"]))
                .unwrap(),
            0
        );
        assert_eq!(db.record_chapters(a, &listed(&["3", "4", "5"])).unwrap(), 2);
        assert_eq!(db.record_chapters(a, &listed(&["4", "5"])).unwrap(), 0);
        let new = db.new_chapters(10).unwrap();
        let numbers: Vec<String> = new.iter().map(|c| c.chapter.to_string()).collect();
        assert_eq!(numbers, ["5", "4"], "newest first");
        assert_eq!(new[0].title.as_deref(), Some("Title 5"));
        assert_eq!(
            (new[0].source.as_str(), new[0].source_chapter.as_str()),
            ("alpha", "5")
        );
        assert!(!new[0].read);
        db.set_read(a, ch("5"), true).unwrap();
        assert!(db.new_chapters(10).unwrap()[0].read);
        assert_eq!(db.new_chapters(1).unwrap().len(), 1);
    }

    #[test]
    fn new_chapters_are_the_library_series_only() {
        let db = Db::open_in_memory().unwrap();
        let a = sid(&db, "a");
        db.record_chapters(a, &listed(&["1"])).unwrap();
        db.record_chapters(a, &listed(&["2"])).unwrap();
        assert!(db.new_chapters(10).unwrap().is_empty());
        db.add_to_library(a).unwrap();
        assert_eq!(db.new_chapters(10).unwrap().len(), 1);
    }

    #[test]
    fn unread_counts_are_listed_chapters_not_read() {
        let db = Db::open_in_memory().unwrap();
        let (a, b) = (sid(&db, "a"), sid(&db, "b"));
        db.record_chapters(a, &listed(&["1", "2", "3"])).unwrap();
        db.set_read(a, ch("1"), true).unwrap();
        db.save_page(a, ch("2"), &alpha(), 3, 20).unwrap();
        // Read chapters the sources don't list don't count.
        db.set_read(a, ch("9"), true).unwrap();
        let counts = db.unread_counts().unwrap();
        assert_eq!(counts.get(&a), Some(&2));
        assert_eq!(counts.get(&b), None, "never listed");
        db.set_all_read(a, &[ch("2"), ch("3")]).unwrap();
        assert_eq!(db.unread_counts().unwrap().get(&a), Some(&0));
    }

    /// Counts and the library are kept between asks, but not past a change, by this hon or
    /// another.
    #[test]
    fn unread_counts_follow_another_connection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hon.db");
        let db = Db::open(&path).unwrap();
        let a = sid(&db, "a");
        db.record_chapters(a, &listed(&["1", "2"])).unwrap();
        assert_eq!(db.unread_counts().unwrap().get(&a), Some(&2));
        assert_eq!(db.unread_counts().unwrap().get(&a), Some(&2), "kept");
        assert!(db.library().unwrap().is_empty());
        let other = Db::open(&path).unwrap();
        other.set_read(a, ch("1"), true).unwrap();
        assert_eq!(db.unread_counts().unwrap().get(&a), Some(&1));
        assert_eq!(db.library().unwrap().len(), 1, "read on the other");
        db.set_read(a, ch("2"), true).unwrap();
        assert_eq!(db.unread_counts().unwrap().get(&a), Some(&0));
    }

    #[test]
    fn the_library_holds_what_was_added_and_reading_alone_adds_nothing() {
        let db = Db::open_in_memory().unwrap();
        let a = sid(&db, "a");
        let b = sid(&db, "b");
        db.set_read(a, ch("1"), true).unwrap();
        assert!(
            db.library_series().unwrap().is_empty(),
            "reading doesn't add"
        );
        db.add_to_library(b).unwrap();
        db.add_to_library(b).unwrap();
        let ids = |db: &Db| {
            db.library_series()
                .unwrap()
                .iter()
                .map(|s| s.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&db), [b]);
        db.remove_from_library(b).unwrap();
        assert!(ids(&db).is_empty());
        assert_eq!(db.library().unwrap().len(), 1, "progress stays");
    }

    #[test]
    fn library_lists_series_by_last_read_with_where_reading_was() {
        let db = Db::open_in_memory().unwrap();
        let a = sid(&db, "a");
        let b = sid(&db, "b");
        sid(&db, "unread");
        let conn = &db.conn;
        db.set_read(a, ch("1"), true).unwrap();
        db.set_read(a, ch("2"), true).unwrap();
        db.save_page(a, ch("3"), &alpha(), 4, 20).unwrap();
        db.set_read(b, ch("7"), true).unwrap();
        conn.execute(
            "UPDATE chapter_progress SET updated_at = 100 WHERE series_id = ?1",
            [a],
        )
        .unwrap();
        conn.execute(
            "UPDATE chapter_progress SET updated_at = 200 WHERE series_id = ?1 AND chapter = '3'",
            [a],
        )
        .unwrap();
        conn.execute(
            "UPDATE chapter_progress SET updated_at = 150 WHERE series_id = ?1",
            [b],
        )
        .unwrap();

        let library = db.library().unwrap();
        let ids: Vec<i64> = library.iter().map(|e| e.series.id).collect();
        assert_eq!(ids, [a, b], "most recent first; no progress, not listed");
        assert_eq!(library[0].chapter, ch("3"));
        assert_eq!(library[0].progress.last_page, Some(4));
        assert_eq!(library[0].progress.page_count, Some(20));
        assert_eq!(library[0].read, 2);
        assert_eq!(library[1].chapter, ch("7"));
        assert!(library[1].progress.read);
    }

    #[test]
    fn library_and_resume_agree_on_a_tie() {
        let db = Db::open_in_memory().unwrap();
        let a = db.series(&keys(&["a"]), "A").unwrap().id;
        for n in ["3", "1", "2"] {
            db.set_read(a, ch(n), true).unwrap();
        }
        db.conn
            .execute("UPDATE chapter_progress SET updated_at = 100", [])
            .unwrap();
        let progress = db.progress(a).unwrap();
        assert_eq!(db.library().unwrap()[0].chapter, ch("3"));
        let all = [ch("1"), ch("2"), ch("3"), ch("4")];
        assert_eq!(resume_chapter(&all, &progress), Some(ch("4")));
    }

    #[test]
    fn series_found_by_any_alias_keeps_first_title() {
        let db = Db::open_in_memory().unwrap();
        let first = db
            .series(
                &keys(&["na honjaman level up", "solo leveling"]),
                "Na Honjaman Level-Up",
            )
            .unwrap();
        let again = db
            .series(
                &keys(&["solo leveling", "only i level up"]),
                "Solo Leveling",
            )
            .unwrap();
        assert_eq!(again, first, "same id, title not overwritten");
        assert_eq!(
            db.series(&keys(&["only i level up"]), "Only I Level Up")
                .unwrap(),
            first,
            "the new alias was learned"
        );
        assert!(db.series(&[], "X").is_err());
    }

    #[test]
    fn migration_from_v1_keeps_data_and_adds_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hon.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute(
            "INSERT INTO series (key, title) VALUES ('solo leveling', 'Solo Leveling')",
            [],
        )
        .unwrap();
        let old_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO chapter_progress (series_id, chapter, read, updated_at)
             VALUES (?1, '3', 1, 0)",
            [old_id],
        )
        .unwrap();
        drop(conn);

        let db = Db::open(&path).unwrap();
        let version: u32 = db
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version as usize, MIGRATIONS.len());
        let s = db
            .series(
                &keys(&["na honjaman level up", "solo leveling"]),
                "Na Honjaman Level-Up",
            )
            .unwrap();
        assert_eq!(
            s,
            Series {
                id: old_id,
                title: "Solo Leveling".into()
            }
        );
        assert!(db.progress(s.id).unwrap()[&ch("3")].read);
    }

    #[test]
    fn save_page_then_read() {
        let db = Db::open_in_memory().unwrap();
        let s = sid(&db, "k");
        let before = now();
        db.save_page(s, ch("112"), &beta(), 13, 38).unwrap();
        let p = db.progress(s).unwrap()[&ch("112")].clone();
        assert!((before..=now()).contains(&p.updated_at), "{p:?}");
        assert_eq!(
            p,
            Progress {
                read: false,
                last_page: Some(13),
                page_count: Some(38),
                source: Some("beta".into()),
                updated_at: p.updated_at,
            }
        );
        db.set_read(s, ch("112"), true).unwrap();
        assert!(db.progress(s).unwrap()[&ch("112")].read);
    }

    #[test]
    fn read_status_shared_resume_page_not() {
        let db = Db::open_in_memory().unwrap();
        let s = sid(&db, "k");
        db.save_page(s, ch("112"), &beta(), 13, 38).unwrap();
        let progress = db.progress(s).unwrap();
        let p = progress.get(&ch("112"));
        assert_eq!(resume_page(p, &beta()), 13);
        assert_eq!(resume_page(p, &alpha()), 0);
        assert_eq!(resume_page(None, &beta()), 0);

        db.set_read(s, ch("112"), true).unwrap();
        let progress = db.progress(s).unwrap();
        assert_eq!(resume_page(progress.get(&ch("112")), &beta()), 0);
    }

    #[test]
    fn unread_clears_page() {
        let db = Db::open_in_memory().unwrap();
        let s = sid(&db, "k");
        db.save_page(s, ch("5"), &alpha(), 7, 20).unwrap();
        db.set_read(s, ch("5"), true).unwrap();
        db.set_read(s, ch("5"), false).unwrap();
        let p = &db.progress(s).unwrap()[&ch("5")];
        assert!(!p.read);
        assert_eq!(p.last_page, None);
        assert_eq!(p.page_count, Some(20));
    }

    #[test]
    fn fractional_chapter_keys() {
        let db = Db::open_in_memory().unwrap();
        let s = sid(&db, "k");
        db.set_read(s, ch("10"), true).unwrap();
        db.save_page(s, ch("10.5"), &alpha(), 2, 9).unwrap();
        let progress = db.progress(s).unwrap();
        assert_eq!(progress.len(), 2);
        assert!(progress[&ch("10")].read);
        assert_eq!(progress[&ch("10")].last_page, None);
        assert!(!progress[&ch("10.5")].read);
        assert_eq!(progress[&ch("10.5")].last_page, Some(2));
    }

    #[test]
    fn reopen_file_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("hon.db");
        {
            let db = Db::open(&path).unwrap();
            let s = sid(&db, "k");
            db.save_page(s, ch("3"), &alpha(), 4, 10).unwrap();
        }
        let db = Db::open(&path).unwrap();
        let s = sid(&db, "k");
        assert_eq!(db.progress(s).unwrap()[&ch("3")].last_page, Some(4));
        let mode: String = db
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }

    #[test]
    fn corrupt_chapter_is_error_unknown_source_is_not() {
        let db = Db::open_in_memory().unwrap();
        let s = sid(&db, "k");
        db.conn
            .execute(
                "INSERT INTO chapter_progress (series_id, chapter, last_page, source, updated_at)
                 VALUES (?1, '1', 5, 'nosuchsource', 0)",
                [s],
            )
            .unwrap();
        let progress = db.progress(s).unwrap();
        let p = progress.get(&ch("1"));
        assert_eq!(p.unwrap().source.as_deref(), Some("nosuchsource"));
        assert_eq!(
            resume_page(p, &alpha()),
            0,
            "a source this hon doesn't know resumes at page 1"
        );
        let unknown = SourceId::new("nosuchsource", "No Such Source");
        assert_eq!(resume_page(p, &unknown), 5, "its own page, once installed");

        let t = sid(&db, "t");
        db.conn
            .execute(
                "INSERT INTO chapter_progress (series_id, chapter, updated_at)
                 VALUES (?1, 'abc', 0)",
                [t],
            )
            .unwrap();
        assert!(db.progress(t).is_err());
    }

    fn touched(entries: &[(&str, bool, i64)]) -> HashMap<ChapterNo, Progress> {
        entries
            .iter()
            .map(|&(n, read, updated_at)| {
                let p = Progress {
                    read,
                    last_page: (!read).then_some(4),
                    page_count: None,
                    source: None,
                    updated_at,
                };
                (ch(n), p)
            })
            .collect()
    }

    #[test]
    fn resume_chapter_follows_the_last_touched() {
        let chapters: Vec<ChapterNo> = ["0", "1", "2", "3", "3.5", "4"].map(ch).to_vec();
        let resume = |entries| resume_chapter(&chapters, &touched(entries));
        assert_eq!(resume(&[]), Some(ch("0")), "nothing read: the first");
        assert_eq!(
            resume(&[("1", false, 1), ("2", true, 9), ("3", true, 9)]),
            Some(ch("3.5")),
            "after the newest read one, not the old stray page"
        );
        assert_eq!(
            resume(&[("1", true, 1), ("3", false, 5)]),
            Some(ch("3")),
            "the newest is in progress"
        );
        assert_eq!(
            resume(&[("3", true, 5), ("3.5", true, 5)]),
            Some(ch("4")),
            "same second: the higher chapter"
        );
        assert_eq!(
            resume(&[("4", true, 5)]),
            Some(ch("4")),
            "all done: the last"
        );
        assert_eq!(
            resume(&[("2.5", true, 5)]),
            Some(ch("3")),
            "a chapter no source has any more"
        );
        assert_eq!(resume_chapter(&[], &touched(&[("1", true, 1)])), None);
    }

    fn plugin_row(id: &str, repo_id: i64, version: u32) -> PluginRow {
        PluginRow {
            id: id.into(),
            repo_id,
            name: id.to_uppercase(),
            version,
            lang: "en".into(),
            nsfw: false,
            file: format!("sources/{id}.lua"),
            sha256: "a".repeat(64),
            removed_from_repo: false,
        }
    }

    #[test]
    fn plugin_sync_upserts_and_cascades() {
        let db = Db::open_in_memory().unwrap();
        let a = db.add_plugin_repo("/a", "dir", "k", "A", "{}").unwrap();
        let b = db.add_plugin_repo("/b", "dir", "k", "B", "{}").unwrap();
        assert!(db.add_plugin_repo("/a", "dir", "k", "A", "{}").is_err());

        let libs = [("util".to_string(), "b".repeat(64))];
        db.sync_plugin_repo(a, "A2", "{\"x\":1}", &[plugin_row("t", a, 1)], &libs)
            .unwrap();
        db.sync_plugin_repo(a, "A2", "{}", &[plugin_row("t", a, 2)], &[])
            .unwrap();
        assert_eq!(db.plugin_sources().unwrap(), [plugin_row("t", a, 2)]);
        assert!(db.plugin_libs(a).unwrap().is_empty());
        assert_eq!(db.plugin_repos().unwrap()[0].name, "A2");

        // A plugin can't move to another repo, and the failed sync changes nothing.
        let err = db
            .sync_plugin_repo(b, "B2", "{}", &[plugin_row("t", b, 9)], &libs)
            .unwrap_err();
        assert_eq!(err.to_string(), "t is installed from another repo");
        assert_eq!(db.plugin_sources().unwrap(), [plugin_row("t", a, 2)]);
        assert_eq!(db.plugin_repos().unwrap()[1].name, "B");
        assert!(db.plugin_libs(b).unwrap().is_empty());

        db.sync_plugin_repo(b, "B", "{}", &[], &libs).unwrap();
        db.remove_plugin_repo(a).unwrap();
        assert!(db.plugin_sources().unwrap().is_empty());
        assert_eq!(db.plugin_libs(b).unwrap().len(), 1);
        assert!(!db.remove_plugin_source("t").unwrap());
    }

    /// hon 0.1.0 writes version 2 and refuses anything newer, so the plugin tables don't
    /// raise it: going back to 0.1.0 must keep working.
    #[test]
    fn plugin_tables_keep_the_v2_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hon.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.execute_batch(MIGRATIONS[1]).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        drop(conn);

        for _ in 0..2 {
            let db = Db::open(&path).unwrap();
            let version: u32 = db
                .conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, 2);
            assert!(db.plugin_sources().unwrap().is_empty());
            assert!(db.plugin_repos().unwrap().is_empty());
            assert!(db.plugin_libs(1).unwrap().is_empty());
            assert!(db.queued("anilist", "1").unwrap().is_empty());
        }
    }

    #[test]
    fn links_belong_to_one_account() {
        let db = Db::open_in_memory().unwrap();
        let s = sid(&db, "k");
        assert_eq!(db.link(s, "anilist", "1").unwrap(), None);
        db.set_link(s, "anilist", "1", Some(42), Some("K")).unwrap();
        db.set_link(s, "anilist", "2", None, None).unwrap();
        assert_eq!(
            db.link(s, "anilist", "1").unwrap(),
            Some(Link {
                remote_id: Some(42),
                title: Some("K".into()),
                synced: None,
            })
        );
        assert_eq!(
            db.link(s, "anilist", "2").unwrap(),
            Some(Link {
                remote_id: None,
                title: None,
                synced: None,
            }),
            "skipped"
        );
        db.set_link(s, "anilist", "1", Some(7), Some("K2")).unwrap();
        assert_eq!(
            db.link(s, "anilist", "1").unwrap().unwrap().remote_id,
            Some(7)
        );
    }

    #[test]
    fn queue_keeps_the_highest_and_follows_the_link() {
        let db = Db::open_in_memory().unwrap();
        let (a, b) = (sid(&db, "a"), sid(&db, "b"));
        db.set_link(a, "anilist", "1", Some(42), None).unwrap();
        db.queue_progress(a, "anilist", "1", 5).unwrap();
        db.queue_progress(a, "anilist", "1", 3).unwrap();
        db.queue_progress(b, "anilist", "1", 9).unwrap();
        db.queue_progress(a, "anilist", "2", 1).unwrap();
        let queued = db.queued("anilist", "1").unwrap();
        assert_eq!(
            queued,
            [
                Queued {
                    series_id: a,
                    progress: 5,
                    remote_id: Some(42)
                },
                Queued {
                    series_id: b,
                    progress: 9,
                    remote_id: None
                },
            ]
        );
        db.set_link(a, "anilist", "1", Some(43), None).unwrap();
        assert_eq!(db.queued("anilist", "1").unwrap()[0].remote_id, Some(43));

        // Sending 5 while 6 was queued keeps the 6.
        db.queue_progress(a, "anilist", "1", 6).unwrap();
        db.dequeue(a, "anilist", "1", 5).unwrap();
        assert_eq!(db.queued("anilist", "1").unwrap()[0].progress, 6);
        db.dequeue(a, "anilist", "1", 6).unwrap();
        db.dequeue(b, "anilist", "1", 9).unwrap();
        assert!(db.queued("anilist", "1").unwrap().is_empty());
        assert_eq!(db.queued("anilist", "2").unwrap().len(), 1);
    }

    #[test]
    fn newer_database_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hon.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", MIGRATIONS.len() as i64 + 1)
            .unwrap();
        drop(conn);
        let err = Db::open(&path).err().unwrap();
        assert_eq!(
            format!("{err:#}"),
            "this database was created by a newer version of hon"
        );
    }
}
