//! The user's own categories for library series, as Mihon has them: named, in an order the
//! user picks, and a series can be in several or in none.
//!
//! What holds:
//! - Deleting a category only takes it off its series. They stay in the library, with their
//!   progress.
//! - A series that leaves the library keeps its categories here, out of sight, and has them
//!   again when it comes back.
//! - No two categories have the same name, whatever the case.

use std::collections::{HashMap, HashSet};

use anyhow::bail;
use rusqlite::{OptionalExtension, params};

use super::Db;

/// Not a migration, for the same reason as `PLUGIN_TABLES`. `position` is only an order: it
/// can have gaps. `new_series_category` has one row at most: none means to ask, `NULL` means
/// no category. Deleting the category it names takes the row with it, so hon asks again.
pub(super) const CATEGORY_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS category (
      id INTEGER PRIMARY KEY, name TEXT NOT NULL, position INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS series_category (
      series_id INTEGER NOT NULL REFERENCES series(id),
      category_id INTEGER NOT NULL REFERENCES category(id) ON DELETE CASCADE,
      PRIMARY KEY (series_id, category_id));
    CREATE INDEX IF NOT EXISTS series_category_category ON series_category(category_id);
    CREATE TABLE IF NOT EXISTS new_series_category (
      id INTEGER PRIMARY KEY CHECK (id = 1),
      category_id INTEGER REFERENCES category(id) ON DELETE CASCADE);
";

/// Which categories the novels are in. The categories are in the manga file, so nothing here
/// can refer to them: `delete_category` takes the rows of one that goes.
pub(super) const NOVEL_CATEGORY_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS series_category (
      series_id INTEGER NOT NULL REFERENCES series(id),
      category_id INTEGER NOT NULL,
      PRIMARY KEY (series_id, category_id));
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Category {
    pub id: i64,
    pub name: String,
}

/// Which category a series added to the library goes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NewSeries {
    /// Ask each time.
    #[default]
    Ask,
    Uncategorized,
    Category(i64),
}

impl Db {
    /// Every category, in the user's order.
    pub fn categories(&self) -> anyhow::Result<Vec<Category>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name FROM category ORDER BY position, id")?;
        let rows = stmt.query_map([], |r| {
            Ok(Category {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Makes a category, last in the order. The name is trimmed; an empty one, or one
    /// another category has, is refused.
    pub fn create_category(&self, name: &str) -> anyhow::Result<Category> {
        let tx = self.conn.unchecked_transaction()?;
        let name = self.free_name(name, None)?;
        let id = tx.query_row(
            "INSERT INTO category (name, position)
             SELECT ?1, COALESCE(MAX(position), -1) + 1 FROM category RETURNING id",
            [&name],
            |r| r.get(0),
        )?;
        self.empty_of_novels(id)?;
        tx.commit()?;
        Ok(Category { id, name })
    }

    /// Renames a category, under the same rules as a new one's name.
    pub fn rename_category(&self, id: i64, name: &str) -> anyhow::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let name = self.free_name(name, Some(id))?;
        tx.execute(
            "UPDATE category SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes a category. Its series stay in the library, in their other categories.
    pub fn delete_category(&self, id: i64) -> anyhow::Result<()> {
        self.empty_of_novels(id)?;
        self.conn
            .execute("DELETE FROM category WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Takes every novel out of category `id`. A new one needs this too: an id is used again
    /// once it's free, and a hon without novels frees one without looking here.
    pub(super) fn empty_of_novels(&self, id: i64) -> anyhow::Result<()> {
        self.novels
            .execute("DELETE FROM series_category WHERE category_id = ?1", [id])?;
        Ok(())
    }

    /// Moves a category to place `to` (from 0) in the order, or the last when that's past it.
    pub fn move_category(&self, id: i64, to: usize) -> anyhow::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let mut order: Vec<i64> = self.categories()?.iter().map(|c| c.id).collect();
        let Some(from) = order.iter().position(|&c| c == id) else {
            return Ok(());
        };
        order.remove(from);
        order.insert(to.min(order.len()), id);
        for (position, id) in order.iter().enumerate() {
            tx.execute(
                "UPDATE category SET position = ?2 WHERE id = ?1",
                params![id, position as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The categories `series` is in, in their order; for one not in the library, those it
    /// had when it left.
    pub fn series_categories(&self, series: i64) -> anyhow::Result<Vec<i64>> {
        let mut stmt = self
            .at(series)
            .prepare("SELECT category_id FROM series_category WHERE series_id = ?1")?;
        let rows = stmt.query_map([series], |r| r.get(0))?;
        let of: HashSet<i64> = rows.collect::<Result<_, _>>()?;
        let all = self.categories()?.into_iter().map(|c| c.id);
        Ok(all.filter(|id| of.contains(id)).collect())
    }

    /// The categories of each library series, in their order, by series id. A series in none
    /// isn't in it.
    pub fn library_categories(&self) -> anyhow::Result<HashMap<i64, Vec<i64>>> {
        let place: HashMap<i64, usize> = self
            .categories()?
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id, i))
            .collect();
        let mut out: HashMap<i64, Vec<i64>> = HashMap::new();
        for conn in self.both() {
            let mut stmt = conn.prepare(
                "SELECT s.series_id, s.category_id FROM series_category s
                 JOIN library l ON l.series_id = s.series_id",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            for row in rows {
                let (series, category) = row?;
                if place.contains_key(&category) {
                    out.entry(series).or_default().push(category);
                }
            }
        }
        for categories in out.values_mut() {
            categories.sort_by_key(|c| place[c]);
        }
        Ok(out)
    }

    /// Puts `series` in exactly these categories. Ones deleted meanwhile are left out.
    pub fn set_series_categories(&self, series: i64, categories: &[i64]) -> anyhow::Result<()> {
        let tx = self.at(series).unchecked_transaction()?;
        self.put_in(series, categories)?;
        tx.commit()?;
        Ok(())
    }

    /// Adds `series` to the library, in exactly these categories.
    pub fn add_to_library_in(&self, series: i64, categories: &[i64]) -> anyhow::Result<()> {
        let tx = self.at(series).unchecked_transaction()?;
        self.add_to_library(series)?;
        self.put_in(series, categories)?;
        tx.commit()?;
        Ok(())
    }

    /// Adds `series` to the library where new series go, and says whether it did: false
    /// means to ask for its categories, then call `add_to_library_in`. A series that was in
    /// the library before goes back in the categories it had.
    pub fn add_as_new(&self, series: i64) -> anyhow::Result<bool> {
        if self.categories()?.is_empty() {
            self.add_to_library(series)?;
            return Ok(true);
        }
        let to = self.new_series()?;
        if to == NewSeries::Ask {
            return Ok(false);
        }
        let mut categories = self.series_categories(series)?;
        if let (true, NewSeries::Category(id)) = (categories.is_empty(), to) {
            categories.push(id);
        }
        self.add_to_library_in(series, &categories)?;
        Ok(true)
    }

    /// Where series added to the library go.
    pub fn new_series(&self) -> anyhow::Result<NewSeries> {
        let row: Option<Option<i64>> = self
            .conn
            .query_row("SELECT category_id FROM new_series_category", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(match row {
            None => NewSeries::Ask,
            Some(None) => NewSeries::Uncategorized,
            Some(Some(id)) => NewSeries::Category(id),
        })
    }

    pub fn set_new_series(&self, to: NewSeries) -> anyhow::Result<()> {
        let category = match to {
            NewSeries::Ask => {
                self.conn.execute("DELETE FROM new_series_category", [])?;
                return Ok(());
            }
            NewSeries::Uncategorized => None,
            NewSeries::Category(id) => Some(id),
        };
        self.conn.execute(
            "INSERT OR REPLACE INTO new_series_category (id, category_id) VALUES (1, ?1)",
            [category],
        )?;
        Ok(())
    }

    /// `name` as a category keeps it, if no category but `own` has it.
    fn free_name(&self, name: &str, own: Option<i64>) -> anyhow::Result<String> {
        let name = tidy(name);
        if name.is_empty() {
            bail!("A category needs a name.");
        }
        // Compared here: SQLite's NOCASE only knows ASCII.
        let lower = name.to_lowercase();
        let taken = self
            .categories()?
            .into_iter()
            .find(|c| Some(c.id) != own && c.name.to_lowercase() == lower);
        if let Some(taken) = taken {
            bail!("You already have a category called {}.", taken.name);
        }
        Ok(name)
    }

    fn put_in(&self, series: i64, categories: &[i64]) -> anyhow::Result<()> {
        let conn = self.at(series);
        conn.execute("DELETE FROM series_category WHERE series_id = ?1", [series])?;
        for c in self
            .categories()?
            .iter()
            .filter(|c| categories.contains(&c.id))
        {
            conn.execute(
                "INSERT INTO series_category (series_id, category_id) VALUES (?1, ?2)",
                [series, c.id],
            )?;
        }
        Ok(())
    }
}

/// A category's name as it's kept.
pub(crate) fn tidy(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;
    use crate::model::{ChapterNo, Kind};

    fn series(db: &Db, title: &str) -> i64 {
        db.series(&[title.to_lowercase()], title).unwrap().id
    }

    fn names(db: &Db) -> Vec<String> {
        let all = db.categories().unwrap();
        all.into_iter().map(|c| c.name).collect()
    }

    fn in_library(db: &Db) -> Vec<String> {
        let all = db.library_series().unwrap();
        all.into_iter().map(|s| s.title).collect()
    }

    /// They share the categories, though they're in another file.
    #[test]
    fn novels_and_manga_are_in_the_same_categories() {
        let db = Db::open_in_memory().unwrap();
        let manga = series(&db, "Overlord");
        let novel = db.series_of(Kind::Novel, &["overlord".into()], "Overlord");
        let novel = novel.unwrap().id;
        let [a, b] = ["A", "B"].map(|name| db.create_category(name).unwrap().id);
        db.add_to_library_in(manga, &[a]).unwrap();
        db.add_to_library_in(novel, &[b, a, 999]).unwrap();
        assert_eq!(db.series_categories(novel).unwrap(), [a, b]);
        db.move_category(b, 0).unwrap();
        let of = db.library_categories().unwrap();
        assert_eq!(of, HashMap::from([(manga, vec![a]), (novel, vec![b, a])]));

        db.delete_category(b).unwrap();
        assert_eq!(db.library_categories().unwrap()[&novel], [a]);
        let again = db.create_category("Again").unwrap().id;
        assert_eq!(again, b, "SQLite gives the id out again");
        assert_eq!(db.series_categories(novel).unwrap(), [a]);

        db.set_new_series(NewSeries::Category(again)).unwrap();
        let next = db.series_of(Kind::Novel, &["next".into()], "Next");
        let next = next.unwrap().id;
        assert!(db.add_as_new(next).unwrap());
        assert_eq!(db.series_categories(next).unwrap(), [again]);
    }

    #[test]
    fn categories_are_made_renamed_and_moved() {
        let db = Db::open_in_memory().unwrap();
        assert!(names(&db).is_empty());
        let a = db.create_category("  To \n read ").unwrap();
        assert_eq!(a.name, "To read");
        let b = db.create_category("Weekly").unwrap();
        let c = db.create_category("Done").unwrap();
        assert_eq!(names(&db), ["To read", "Weekly", "Done"], "new ones last");

        db.rename_category(b.id, "Every week").unwrap();
        assert_eq!(names(&db), ["To read", "Every week", "Done"]);

        db.move_category(c.id, 0).unwrap();
        assert_eq!(names(&db), ["Done", "To read", "Every week"]);
        db.move_category(c.id, 1).unwrap();
        assert_eq!(names(&db), ["To read", "Done", "Every week"]);
        db.move_category(a.id, 99).unwrap();
        assert_eq!(names(&db), ["Done", "Every week", "To read"]);
        db.move_category(12345, 0).unwrap();

        db.delete_category(c.id).unwrap();
        db.create_category("New").unwrap();
        assert_eq!(names(&db), ["Every week", "To read", "New"]);
    }

    #[test]
    fn names_are_never_empty_or_the_same() {
        let db = Db::open_in_memory().unwrap();
        let a = db.create_category("Été").unwrap();
        let b = db.create_category("Weekly").unwrap();
        for bad in ["", "  \t", "ÉTÉ", " été "] {
            assert!(db.create_category(bad).is_err(), "{bad:?}");
            assert!(db.rename_category(b.id, bad).is_err(), "{bad:?}");
        }
        assert_eq!(names(&db), ["Été", "Weekly"]);
        db.rename_category(a.id, "ÉTÉ").unwrap();
        assert_eq!(names(&db), ["ÉTÉ", "Weekly"], "its own name is free to it");
        assert_eq!(
            db.create_category("weekly").unwrap_err().to_string(),
            "You already have a category called Weekly."
        );
    }

    #[test]
    fn a_series_can_be_in_several_categories() {
        let db = Db::open_in_memory().unwrap();
        let (s, other) = (series(&db, "Dandadan"), series(&db, "Bleach"));
        let a = db.create_category("A").unwrap().id;
        let b = db.create_category("B").unwrap().id;
        db.add_to_library_in(s, &[b, a, a]).unwrap();
        db.add_to_library(other).unwrap();
        assert_eq!(db.series_categories(s).unwrap(), [a, b], "in their order");
        assert_eq!(
            db.library_categories().unwrap(),
            HashMap::from([(s, vec![a, b])])
        );
        // One deleted by another hon while this one was asking is left out.
        db.set_series_categories(s, &[b, 999]).unwrap();
        assert_eq!(db.series_categories(s).unwrap(), [b]);
        db.set_series_categories(s, &[]).unwrap();
        assert!(db.library_categories().unwrap().is_empty());
        assert_eq!(in_library(&db).len(), 2);
    }

    #[test]
    fn deleting_a_category_keeps_its_series_and_their_progress() {
        let db = Db::open_in_memory().unwrap();
        let s = series(&db, "Dandadan");
        let a = db.create_category("A").unwrap().id;
        let b = db.create_category("B").unwrap().id;
        db.add_to_library_in(s, &[a, b]).unwrap();
        db.set_read(s, ChapterNo::parse("1").unwrap(), true)
            .unwrap();
        let progress = db.progress(s).unwrap();

        db.delete_category(a).unwrap();
        assert_eq!(db.series_categories(s).unwrap(), [b]);
        db.delete_category(b).unwrap();
        assert!(db.series_categories(s).unwrap().is_empty());
        assert_eq!(in_library(&db), ["Dandadan"]);
        assert_eq!(db.progress(s).unwrap(), progress);
    }

    #[test]
    fn a_series_back_in_the_library_has_its_categories_again() {
        let db = Db::open_in_memory().unwrap();
        let s = series(&db, "Dandadan");
        let a = db.create_category("A").unwrap().id;
        let b = db.create_category("B").unwrap().id;
        db.add_to_library_in(s, &[a]).unwrap();
        db.remove_from_library(s).unwrap();
        assert!(
            db.library_categories().unwrap().is_empty(),
            "a series out of the library counts in no category"
        );
        assert_eq!(db.series_categories(s).unwrap(), [a]);

        db.set_new_series(NewSeries::Category(b)).unwrap();
        assert!(db.add_as_new(s).unwrap());
        assert_eq!(db.library_categories().unwrap()[&s], [a]);
    }

    #[test]
    fn new_series_go_where_the_setting_says() {
        let db = Db::open_in_memory().unwrap();
        let s = |n: &str| series(&db, n);
        assert_eq!(db.new_series().unwrap(), NewSeries::Ask);
        assert!(db.add_as_new(s("One")).unwrap(), "nothing to ask about");
        assert_eq!(in_library(&db), ["One"]);

        let a = db.create_category("A").unwrap().id;
        assert!(!db.add_as_new(s("Two")).unwrap());
        assert_eq!(in_library(&db), ["One"], "asking adds nothing yet");

        db.set_new_series(NewSeries::Uncategorized).unwrap();
        assert_eq!(db.new_series().unwrap(), NewSeries::Uncategorized);
        assert!(db.add_as_new(s("Two")).unwrap());
        assert!(db.library_categories().unwrap().is_empty());

        db.set_new_series(NewSeries::Category(a)).unwrap();
        assert_eq!(db.new_series().unwrap(), NewSeries::Category(a));
        assert!(db.add_as_new(s("Three")).unwrap());
        assert_eq!(db.library_categories().unwrap()[&s("Three")], [a]);

        db.create_category("B").unwrap();
        db.delete_category(a).unwrap();
        assert_eq!(db.new_series().unwrap(), NewSeries::Ask);
        db.set_new_series(NewSeries::Uncategorized).unwrap();
        db.set_new_series(NewSeries::Ask).unwrap();
        assert_eq!(db.new_series().unwrap(), NewSeries::Ask);
    }

    /// A database as hon 0.2.2 left it: every table but the categories'. Opening it keeps the
    /// library and the version, so 0.2.2 can still open it after.
    #[test]
    fn a_library_from_before_categories_keeps_every_series() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hon.db");
        let conn = Connection::open(&path).unwrap();
        for sql in super::super::MIGRATIONS {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 2).unwrap();
        conn.execute_batch(super::super::LIBRARY_TABLE).unwrap();
        conn.execute_batch(
            "INSERT INTO series (id, key, title) VALUES (1, 'a', 'A'), (2, 'b', 'B'), (3, 'c', 'C');
             INSERT INTO library (series_id, added_at) VALUES (1, 10), (2, 20);
             INSERT INTO chapter_progress (series_id, chapter, read, updated_at)
               VALUES (1, '1', 1, 5), (3, '7', 1, 6);",
        )
        .unwrap();
        drop(conn);

        for _ in 0..2 {
            let db = Db::open(&path).unwrap();
            assert_eq!(in_library(&db), ["B", "A"]);
            assert_eq!(db.library().unwrap().len(), 2, "progress is kept");
            assert!(db.categories().unwrap().is_empty());
            assert!(db.library_categories().unwrap().is_empty());
            assert_eq!(db.new_series().unwrap(), NewSeries::Ask);
            let version: u32 = db
                .conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, 2);
        }

        let db = Db::open(&path).unwrap();
        let c = db.create_category("Weekly").unwrap();
        db.set_series_categories(1, &[c.id]).unwrap();
        drop(db);
        let db = Db::open(&path).unwrap();
        assert_eq!(names(&db), ["Weekly"]);
        assert_eq!(
            db.library_categories().unwrap(),
            HashMap::from([(1, vec![c.id])])
        );
    }
}
