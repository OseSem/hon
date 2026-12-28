//! hon's library and the tracker's list kept in step: what's on the list joins the library,
//! and what's in the library goes on the list.
//!
//! An entry joins the library once. Taking it out of the library afterwards sticks: the
//! caller keeps the entries taken in so far and passes them back as `seen`.

use std::collections::HashSet;

use super::{Listed, Status, Unit, local_number};
use crate::db::Db;
use crate::model::normalize_title;

/// Puts each listed entry not in `seen` in the library: the series linked to it, else the
/// series one of its titles names (linked to it now, unless that series was linked to
/// something else), else a new series. Returns the entries taken in.
pub fn take_in_list(
    db: &Db,
    tracker: &str,
    account: &str,
    listed: &[Listed],
    seen: &HashSet<i64>,
) -> anyhow::Result<Vec<i64>> {
    let mut taken = Vec::new();
    for entry in listed.iter().filter(|l| !seen.contains(&l.id)) {
        let series = match db.linked_series(tracker, account, entry.id)? {
            Some(series) => series,
            None => {
                let mut keys: Vec<String> =
                    entry.titles.iter().map(|t| normalize_title(t)).collect();
                keys.retain(|k| !k.is_empty());
                keys.dedup();
                if keys.is_empty() {
                    continue;
                }
                let series = db.series_of(entry.kind, &keys, &entry.title)?;
                if db.link(series.id, tracker, account)?.is_none() {
                    db.set_link(
                        series.id,
                        tracker,
                        account,
                        Some(entry.id),
                        Some(&entry.title),
                    )?;
                }
                series.id
            }
        };
        db.add_to_library(series)?;
        taken.push(entry.id);
    }
    Ok(taken)
}

/// What to put on the list for each library series linked to an entry not in `on_list`:
/// the entry, hon's number for it and what that counts, and reading once something's read,
/// else planning. Series a restore brought in are left out until they're read here.
pub fn missing_from_list(
    db: &Db,
    tracker: &str,
    account: &str,
    on_list: &HashSet<i64>,
) -> anyhow::Result<Vec<(i64, Unit, u32, Status)>> {
    let mut missing: Vec<(i64, Unit, u32, Status)> = Vec::new();
    for series in db.library_series()? {
        let Some(id) = db
            .link(series.id, tracker, account)?
            .and_then(|l| l.remote_id)
        else {
            continue;
        };
        if on_list.contains(&id)
            || missing.iter().any(|&(m, ..)| m == id)
            || db.tracking_held(series.id)?
        {
            continue;
        }
        let number = local_number(db, series.id)?;
        let unit = Unit::of(db, series.id)?;
        missing.push((id, unit, number, first_status(number)));
    }
    Ok(missing)
}

/// The status an entry goes on the list with.
pub fn first_status(number: u32) -> Status {
    if number > 0 {
        Status::Current
    } else {
        Status::Planning
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ChapterNo, Kind};
    use crate::track::ANILIST;

    fn listed(id: i64, titles: &[&str]) -> Listed {
        Listed {
            id,
            kind: Kind::Manga,
            title: titles[0].into(),
            titles: titles.iter().map(|t| t.to_string()).collect(),
        }
    }

    fn library(db: &Db) -> Vec<String> {
        db.library_series()
            .unwrap()
            .into_iter()
            .map(|s| s.title)
            .collect()
    }

    #[test]
    fn listed_entries_join_the_library_once() {
        let db = Db::open_in_memory().unwrap();
        // Read in hon before, under its romaji title, and never linked.
        let berserk = db.series(&[normalize_title("Berserk")], "Berserk").unwrap();
        // Linked from the terminal, and not in the library.
        let bleach = db.series(&["bleach".into()], "Bleach").unwrap();
        db.set_link(bleach.id, ANILIST, "8", Some(1), Some("Bleach"))
            .unwrap();
        let list = [
            listed(1, &["Bleach"]),
            listed(2, &["Berserk"]),
            listed(3, &["Dandadan", "Dan Da Dan"]),
        ];
        let taken = take_in_list(&db, ANILIST, "8", &list, &HashSet::new()).unwrap();
        assert_eq!(taken, [1, 2, 3]);
        let mut titles = library(&db);
        titles.sort();
        assert_eq!(titles, ["Berserk", "Bleach", "Dandadan"]);
        let link = db.link(berserk.id, ANILIST, "8").unwrap().unwrap();
        assert_eq!(link.remote_id, Some(2), "the series read before is linked");
        let dandadan = db.find_series(&["dan da dan".into()]).unwrap().unwrap();
        assert_eq!(
            db.link(dandadan, ANILIST, "8").unwrap().unwrap().remote_id,
            Some(3)
        );

        // Taken out of the library, it stays out.
        db.remove_from_library(bleach.id).unwrap();
        let seen: HashSet<i64> = taken.into_iter().collect();
        assert!(
            take_in_list(&db, ANILIST, "8", &list, &seen)
                .unwrap()
                .is_empty()
        );
        assert!(!library(&db).contains(&"Bleach".to_string()));
    }

    #[test]
    fn a_listed_novel_joins_as_a_novel() {
        let db = Db::open_in_memory().unwrap();
        let manga = db.series(&["overlord".into()], "Overlord").unwrap();
        let novel = Listed {
            kind: Kind::Novel,
            ..listed(7, &["Overlord"])
        };
        take_in_list(&db, ANILIST, "8", &[novel], &HashSet::new()).unwrap();
        let joined = db.library_series().unwrap();
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].kind(), Kind::Novel);
        assert_eq!(db.link(manga.id, ANILIST, "8").unwrap(), None);
    }

    #[test]
    fn a_series_linked_elsewhere_keeps_its_link() {
        let db = Db::open_in_memory().unwrap();
        let s = db.series(&["one piece".into()], "One Piece").unwrap();
        db.set_link(s.id, ANILIST, "8", Some(99), None).unwrap();
        take_in_list(
            &db,
            ANILIST,
            "8",
            &[listed(5, &["One Piece"])],
            &HashSet::new(),
        )
        .unwrap();
        assert_eq!(
            db.link(s.id, ANILIST, "8").unwrap().unwrap().remote_id,
            Some(99)
        );
        assert_eq!(library(&db), ["One Piece"]);
    }

    #[test]
    fn linked_library_series_off_the_list_go_on_it() {
        let db = Db::open_in_memory().unwrap();
        let add = |key: &str, remote: Option<i64>| {
            let s = db.series(&[key.into()], key).unwrap();
            db.add_to_library(s.id).unwrap();
            if let Some(r) = remote {
                db.set_link(s.id, ANILIST, "8", Some(r), None).unwrap();
            }
            s.id
        };
        let read = add("read", Some(1));
        db.set_read(read, ChapterNo::parse("4").unwrap(), true)
            .unwrap();
        add("unread", Some(2));
        add("listed", Some(3));
        add("unlinked", None);
        let untracked = add("untracked", None);
        db.set_link(untracked, ANILIST, "8", None, None).unwrap();
        let on_list: HashSet<i64> = [3].into();
        let mut missing = missing_from_list(&db, ANILIST, "8", &on_list).unwrap();
        missing.sort_by_key(|m| m.0);
        assert_eq!(
            missing,
            [
                (1, Unit::Chapters, 4, Status::Current),
                (2, Unit::Chapters, 0, Status::Planning)
            ]
        );
    }
}
