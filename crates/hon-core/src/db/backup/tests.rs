use std::path::PathBuf;

use super::*;
use crate::model::test_ids::*;
use crate::model::{ChapterRef, MangaRef, SourceId};
use crate::track::{ANILIST, library::missing_from_list, queue_local};

fn ch(s: &str) -> ChapterNo {
    ChapterNo::parse(s).unwrap()
}

fn add(db: &Db, title: &str) -> i64 {
    db.series(&[title.to_lowercase()], title).unwrap().id
}

fn find(db: &Db, key: &str) -> Option<i64> {
    db.find_series(&[key.to_string()]).unwrap()
}

/// Sets when a chapter's progress was saved.
fn at(db: &Db, series: i64, chapter: &str, updated_at: i64) {
    let n = db
        .conn
        .execute(
            "UPDATE chapter_progress SET updated_at = ?3 WHERE series_id = ?1 AND chapter = ?2",
            params![series, chapter, updated_at],
        )
        .unwrap();
    assert_eq!(n, 1);
}

fn restore(db: &Db, library: &Library, mode: Mode) {
    db.restore_library(library, mode, Settings::default(), &[])
        .unwrap()
        .commit()
        .unwrap();
}

/// A library with something in every table a backup covers.
fn full() -> Db {
    let db = Db::open_in_memory().unwrap();
    let a = db
        .series(&["berserk".into(), "beruseruku".into()], "Berserk")
        .unwrap()
        .id;
    db.add_to_library(a).unwrap();
    db.save_page(a, ch("10.5"), &alpha(), 4, 20).unwrap();
    db.set_read(a, ch("9"), true).unwrap();
    db.set_series_sources(
        a,
        &[MangaRef {
            source: alpha(),
            id: "m1".into(),
            title: "Berserk".into(),
            alt_titles: Vec::new(),
            url: "https://x/m1".into(),
        }],
    )
    .unwrap();
    let listed = |n: &str| ChapterRef {
        source: alpha(),
        id: format!("c{n}"),
        number: ch(n),
        title: Some(format!("Chapter {n}")),
        published: None,
    };
    db.record_chapters(a, &[listed("9"), listed("10")]).unwrap();
    db.record_chapters(a, &[listed("11")]).unwrap();
    db.set_link(a, ANILIST, "8", Some(30002), Some("Berserk"))
        .unwrap();
    db.queue_progress(a, ANILIST, "8", 9).unwrap();
    let b = add(&db, "Untracked");
    db.set_read(b, ch("1"), true).unwrap();
    db.set_link(b, ANILIST, "8", None, None).unwrap();
    let weekly = db.create_category("Weekly").unwrap().id;
    let done = db.create_category("Done").unwrap().id;
    db.create_category("Empty").unwrap();
    db.move_category(done, 0).unwrap();
    db.set_series_categories(a, &[weekly, done]).unwrap();
    // It isn't in the library, so this waits out of sight.
    db.set_series_categories(b, &[weekly]).unwrap();
    db.set_new_series(NewSeries::Category(weekly)).unwrap();
    // The novel goes by the manga's title.
    let novel = novel(&db, "Berserk");
    db.add_to_library_in(novel, &[done]).unwrap();
    db.save_page(novel, key("3:7"), &alpha(), 41, 90).unwrap();
    db.set_read(novel, key("3:6"), true).unwrap();
    db.set_read(novel, key("1:10"), true).unwrap();
    db.set_link(novel, ANILIST, "8", Some(85000), Some("Berserk"))
        .unwrap();
    db
}

fn novel(db: &Db, title: &str) -> i64 {
    let keys = [title.to_lowercase()];
    db.series_of(Kind::Novel, &keys, title).unwrap().id
}

fn key(s: &str) -> ChapterNo {
    ChapterNo::parse_key(s).unwrap()
}

fn category_names(db: &Db) -> Vec<String> {
    let all = db.categories().unwrap();
    all.into_iter().map(|c| c.name).collect()
}

/// The names of the categories `series` is in.
fn categories_of(db: &Db, series: i64) -> Vec<String> {
    let all = db.categories().unwrap();
    let of = db.series_categories(series).unwrap();
    all.into_iter()
        .filter(|c| of.contains(&c.id))
        .map(|c| c.name)
        .collect()
}

/// As a hon from before categories and source settings saved it.
fn before_categories(db: &Db) -> Library {
    let mut library = db.save_library().unwrap();
    library.categories = None;
    for s in &mut library.series {
        s.categories.clear();
    }
    for repo in &mut library.repos {
        repo.settings = None;
    }
    library
}

#[test]
fn a_backup_restored_into_an_empty_hon_is_the_same_library() {
    let old = full();
    let saved = old.save_library().unwrap();
    for mode in [Mode::Merge, Mode::Replace] {
        let new = Db::open_in_memory().unwrap();
        // Ids differ here, as on another machine.
        add(&new, "Something else");
        restore(&new, &saved, mode);
        let mut again = new.save_library().unwrap();
        again.series.retain(|s| s.key != "something else");
        assert_eq!(again, saved);
        let id = find(&new, "beruseruku").unwrap();
        assert_ne!(Some(id), find(&old, "beruseruku"));
        assert_eq!(new.series_by_id(id).unwrap().unwrap().title, "Berserk");
        let page = &new.progress(id).unwrap()[&ch("10.5")];
        assert_eq!((page.last_page, page.page_count), (Some(4), Some(20)));
        assert_eq!(category_names(&new), ["Done", "Weekly", "Empty"]);
        assert_eq!(categories_of(&new, id), ["Done", "Weekly"]);
        let weekly = new.categories().unwrap()[1].id;
        assert_eq!(new.new_series().unwrap(), NewSeries::Category(weekly));
        assert_eq!(new.new_chapters(9).unwrap().len(), 1, "the update stays");
        assert!(
            new.queued(ANILIST, "8").unwrap().is_empty(),
            "what waited to be sent there isn't sent from here"
        );
    }
}

#[test]
fn a_novel_and_its_manga_come_back_apart() {
    let old = full();
    let saved = old.save_library().unwrap();
    let novels = saved.novels.as_ref().unwrap();
    let chapters: Vec<&str> = novels[0].progress.iter().map(|p| &*p.chapter).collect();
    assert_eq!(chapters, ["1:10", "3:6", "3:7"]);
    for mode in [Mode::Merge, Mode::Replace] {
        let new = Db::open_in_memory().unwrap();
        let other = novel(&new, "Other");
        restore(&new, &saved, mode);
        let manga = find(&new, "berserk").unwrap();
        let id = new.find_series_of(Kind::Novel, &["berserk".into()]);
        let id = id.unwrap().unwrap();
        assert!(id > other, "an id never comes to mean another series");
        assert_ne!(id, manga);
        let progress = new.progress(id).unwrap();
        assert_eq!(progress.len(), 3);
        assert_eq!(progress[&key("3:7")].last_page, Some(41));
        assert!(!new.progress(manga).unwrap().contains_key(&key("3:7")));
        assert_eq!(categories_of(&new, id), ["Done"]);
        assert!(new.tracking_held(id).unwrap());
        assert_eq!(new.series_keys().unwrap()[&id], "berserk");
        let left = new.series_by_id(other).unwrap().is_some();
        assert_eq!(left, mode == Mode::Merge);
        new.set_read(id, key("3:7"), true).unwrap();
        assert!(!new.tracking_held(id).unwrap(), "read here since");
        assert!(new.tracking_held(manga).unwrap());
    }
}

#[test]
fn a_backup_from_before_novels_leaves_the_ones_here() {
    let db = full();
    let before = db.save_library().unwrap();
    let mut saved = before.clone();
    saved.novels = None;
    for mode in [Mode::Merge, Mode::Replace] {
        restore(&db, &saved, mode);
        assert_eq!(db.save_library().unwrap(), before);
    }
}

#[test]
fn merging_keeps_read_chapters_and_the_newest_page() {
    let (here, there) = (Db::open_in_memory().unwrap(), Db::open_in_memory().unwrap());
    let (a, b) = (add(&here, "A"), add(&there, "A"));
    // 1: read there, opened again here later. 2: read here, not there.
    there.set_read(b, ch("1"), true).unwrap();
    at(&there, b, "1", 100);
    here.save_page(a, ch("1"), &alpha(), 3, 20).unwrap();
    at(&here, a, "1", 200);
    here.set_read(a, ch("2"), true).unwrap();
    at(&here, a, "2", 100);
    there.save_page(b, ch("2"), &beta(), 5, 22).unwrap();
    at(&there, b, "2", 200);
    // 3 and 4: pages on both sides, the newer one wins.
    for (chapter, ours, theirs) in [("3", 100, 200), ("4", 200, 100)] {
        here.save_page(a, ch(chapter), &alpha(), 1, 20).unwrap();
        at(&here, a, chapter, ours);
        there.save_page(b, ch(chapter), &beta(), 9, 22).unwrap();
        at(&there, b, chapter, theirs);
    }
    restore(&here, &there.save_library().unwrap(), Mode::Merge);
    let p = here.progress(a).unwrap();
    let of = |n: &str| {
        let p = &p[&ch(n)];
        (p.read, p.last_page, p.source.as_deref(), p.updated_at)
    };
    assert_eq!(of("1"), (true, Some(3), Some("alpha"), 200));
    assert_eq!(of("2"), (true, Some(5), Some("beta"), 200));
    assert_eq!(of("3"), (false, Some(9), Some("beta"), 200));
    assert_eq!(of("4"), (false, Some(1), Some("alpha"), 200));
}

#[test]
fn merging_removes_nothing_and_keeps_links_here() {
    let (here, there) = (Db::open_in_memory().unwrap(), Db::open_in_memory().unwrap());
    let only_here = add(&here, "Only here");
    here.add_to_library(only_here).unwrap();
    let a = add(&here, "A");
    here.set_link(a, ANILIST, "8", Some(1), None).unwrap();
    here.queue_progress(a, ANILIST, "8", 3).unwrap();
    let b = add(&there, "A");
    there.set_link(b, ANILIST, "8", Some(2), None).unwrap();
    there.set_link(b, ANILIST, "9", Some(3), None).unwrap();
    restore(&here, &there.save_library().unwrap(), Mode::Merge);
    let titles: Vec<String> = here
        .library_series()
        .unwrap()
        .into_iter()
        .map(|s| s.title)
        .collect();
    assert_eq!(titles, ["Only here"]);
    let link = |account| here.link(a, ANILIST, account).unwrap().unwrap().remote_id;
    assert_eq!((link("8"), link("9")), (Some(1), Some(3)));
    assert_eq!(here.queued(ANILIST, "8").unwrap().len(), 1);
}

#[test]
fn replacing_leaves_what_the_backup_has_under_the_same_ids() {
    let here = full();
    let saved = here.save_library().unwrap();
    let berserk = find(&here, "berserk").unwrap();
    here.set_read(berserk, ch("50"), true).unwrap();
    let later = add(&here, "Added later");
    here.add_to_library(later).unwrap();
    restore(&here, &saved, Mode::Replace);
    assert_eq!(here.save_library().unwrap(), saved);
    assert_eq!(find(&here, "berserk"), Some(berserk), "ids stay");
    assert_eq!(find(&here, "added later"), None);
    assert!(
        here.set_read(later, ch("1"), true).is_err(),
        "a hon still showing the series can't write to another one"
    );
    let new = Library {
        series: vec![SavedSeries {
            key: "new".into(),
            title: "New".into(),
            ..SavedSeries::default()
        }],
        ..Library::default()
    };
    restore(&here, &new, Mode::Replace);
    assert!(find(&here, "new").unwrap() > berserk, "old ids stay unused");
}

/// A hon with categories of its own: Berserk is in "Mine", and "weekly" is spelled its way.
fn with_categories() -> (Db, i64) {
    let db = Db::open_in_memory().unwrap();
    let berserk = add(&db, "Berserk");
    db.add_to_library(berserk).unwrap();
    db.create_category("weekly").unwrap();
    let mine = db.create_category("Mine").unwrap().id;
    db.set_series_categories(berserk, &[mine]).unwrap();
    (db, berserk)
}

#[test]
fn merging_adds_categories_after_the_ones_here() {
    let saved = full().save_library().unwrap();
    let (here, berserk) = with_categories();
    let ids = |db: &Db| -> Vec<i64> { db.categories().unwrap().iter().map(|c| c.id).collect() };
    let before = ids(&here);
    for _ in 0..2 {
        restore(&here, &saved, Mode::Merge);
        assert_eq!(category_names(&here), ["weekly", "Mine", "Done", "Empty"]);
        assert_eq!(ids(&here)[..2], before);
        assert_eq!(categories_of(&here, berserk), ["weekly", "Mine", "Done"]);
        assert_eq!(here.new_series().unwrap(), NewSeries::Ask, "a setting");
    }
    here.restore_library(&saved, Mode::Merge, Settings::Yes, &[])
        .unwrap()
        .commit()
        .unwrap();
    let weekly = NewSeries::Category(before[0]);
    assert_eq!(here.new_series().unwrap(), weekly);
}

#[test]
fn replacing_leaves_only_the_backups_categories() {
    let saved = full().save_library().unwrap();
    let (here, berserk) = with_categories();
    let old = here.categories().unwrap();
    here.set_new_series(NewSeries::Category(old[1].id)).unwrap();
    restore(&here, &saved, Mode::Replace);
    let now = here.categories().unwrap();
    assert_eq!(category_names(&here), ["Done", "Weekly", "Empty"]);
    assert_eq!(categories_of(&here, berserk), ["Done", "Weekly"]);
    assert_eq!(now[1].id, old[0].id, "the same category keeps its id");
    assert!(now[0].id > old[1].id && now[2].id > old[1].id);
    let weekly = NewSeries::Category(now[1].id);
    assert_eq!(here.new_series().unwrap(), weekly);

    // One made without any categories takes them all away.
    let none = Db::open_in_memory().unwrap().save_library().unwrap();
    restore(&here, &none, Mode::Replace);
    assert!(category_names(&here).is_empty());
    assert_eq!(here.new_series().unwrap(), NewSeries::Ask);
}

#[test]
fn a_backup_from_before_categories_leaves_the_ones_here() {
    let saved = before_categories(&full());
    for mode in [Mode::Merge, Mode::Replace] {
        let (here, berserk) = with_categories();
        let mine = here.categories().unwrap()[1].id;
        here.set_new_series(NewSeries::Category(mine)).unwrap();
        let gone = add(&here, "Not in the backup");
        here.set_series_categories(gone, &[mine]).unwrap();
        restore(&here, &saved, mode);
        assert_eq!(category_names(&here), ["weekly", "Mine"]);
        assert_eq!(categories_of(&here, berserk), ["Mine"]);
        assert_eq!(here.new_series().unwrap(), NewSeries::Category(mine));
        assert_eq!(here.progress(berserk).unwrap().len(), 2);
        let left = categories_of(&here, gone).len();
        assert_eq!(left, usize::from(mode == Mode::Merge));
    }
}

#[test]
fn a_restore_not_committed_changes_nothing() {
    let db = full();
    let before = db.save_library().unwrap();
    let pending = db
        .restore_library(&Library::default(), Mode::Replace, Settings::default(), &[])
        .unwrap();
    drop(pending);
    assert_eq!(db.save_library().unwrap(), before);
    assert_eq!(db.queued(ANILIST, "8").unwrap().len(), 1);
}

#[test]
fn restored_progress_waits_for_the_next_chapter_read_here() {
    let saved = full().save_library().unwrap();
    let db = Db::open_in_memory().unwrap();
    restore(&db, &saved, Mode::Merge);
    let id = find(&db, "berserk").unwrap();
    let missing = || missing_from_list(&db, ANILIST, "8", &Default::default()).unwrap();

    assert!(!queue_local(&db, ANILIST, "8", id).unwrap(), "opening it");
    assert!(missing().is_empty(), "starting hon-gui");
    db.save_page(id, ch("10"), &alpha(), 2, 20).unwrap();
    db.set_all_read(id, &[ch("8")]).unwrap();
    db.set_read(id, ch("8"), false).unwrap();
    assert!(!queue_local(&db, ANILIST, "8", id).unwrap(), "part of one");

    db.set_read(id, ch("10"), true).unwrap();
    assert!(queue_local(&db, ANILIST, "8", id).unwrap());
    assert_eq!(db.queued(ANILIST, "8").unwrap()[0].progress, 10);
    assert_eq!(missing().len(), 1);

    // Restoring it again brings nothing new, so nothing is held back again.
    restore(&db, &saved, Mode::Merge);
    assert!(!db.tracking_held(id).unwrap());
}

#[test]
fn files_on_disk_are_only_taken_from_this_hons_folders() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Comics");
    let outside = dir.path().join("Elsewhere");
    for folder in [&root, &outside] {
        std::fs::create_dir(folder).unwrap();
        std::fs::write(folder.join("a.cbz"), "").unwrap();
    }
    let sneaky = root.join("..").join("Elsewhere").join("a.cbz");
    let paths = [
        root.join("a.cbz"),
        root.join("gone.cbz"),
        outside.join("a.cbz"),
        sneaky,
    ];
    let library = Library {
        series: vec![SavedSeries {
            key: "a".into(),
            title: "A".into(),
            chapters: (1..)
                .zip(&paths)
                .map(|(n, path): (u32, &PathBuf)| SavedChapter {
                    chapter: n.to_string(),
                    title: None,
                    published: None,
                    found_at: None,
                    source: local::SLUG.into(),
                    id: path.to_str().unwrap().into(),
                })
                .collect(),
            ..SavedSeries::default()
        }],
        ..Library::default()
    };
    let db = Db::open_in_memory().unwrap();
    db.restore_library(&library, Mode::Merge, Settings::default(), &[root])
        .unwrap()
        .commit()
        .unwrap();
    let kept = db.save_library().unwrap().series.remove(0).chapters;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0].id, paths[0].to_str().unwrap());
}

/// A novel's place on disk is in its address and in its chapters' ids.
#[test]
fn novels_on_disk_are_only_taken_from_this_hons_folders() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Books");
    let outside = dir.path().join("Elsewhere");
    for folder in [&root, &outside] {
        std::fs::create_dir(folder).unwrap();
        std::fs::write(folder.join("a.epub"), "").unwrap();
    }
    let on_disk = |title: &str, folder: &PathBuf| {
        let path = folder.join("a.epub").to_str().unwrap().to_string();
        SavedSeries {
            key: title.into(),
            title: title.into(),
            sources: vec![SavedSource {
                source: novels::SLUG.into(),
                id: title.into(),
                title: title.into(),
                url: path.clone(),
            }],
            chapters: vec![SavedChapter {
                chapter: "1:2".into(),
                title: None,
                published: None,
                found_at: None,
                source: novels::SLUG.into(),
                id: format!("2:{path}"),
            }],
            ..SavedSeries::default()
        }
    };
    let library = Library {
        novels: Some(vec![on_disk("in", &root), on_disk("out", &outside)]),
        ..Library::default()
    };
    let db = Db::open_in_memory().unwrap();
    db.restore_library(&library, Mode::Merge, Settings::default(), &[root])
        .unwrap()
        .commit()
        .unwrap();
    let kept = db.save_library().unwrap().novels.unwrap();
    assert_eq!((kept[0].sources.len(), kept[0].chapters.len()), (1, 1));
    assert_eq!((kept[1].sources.len(), kept[1].chapters.len()), (0, 0));
}

/// Another hon writing while a backup is taken, and while a restore is pending.
#[test]
fn another_hon_can_have_the_database_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hon.db");
    let (one, two) = (Db::open(&path).unwrap(), Db::open(&path).unwrap());
    let id = add(&one, "A");
    let saved = one.save_library().unwrap();
    let pending = one
        .restore_library(&saved, Mode::Replace, Settings::default(), &[])
        .unwrap();
    assert_eq!(two.save_library().unwrap(), saved, "sees it as it was");
    two.conn
        .busy_timeout(std::time::Duration::from_millis(20))
        .unwrap();
    let source = SourceId::new("alpha", "Alpha");
    assert!(two.save_page(id, ch("1"), &source, 1, 2).is_err());
    pending.commit().unwrap();
    two.save_page(id, ch("1"), &source, 1, 2).unwrap();
    assert_eq!(one.progress(id).unwrap().len(), 1);
}
