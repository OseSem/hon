use hon_core::db::{NewSeries, now};
use hon_core::model::{ChapterNo, SourceId};
use hon_core::track::ANILIST;
use tempfile::TempDir;

use super::*;
use crate::prefs::{Backdrop, OpenTab, WELCOME};

struct Hon {
    dir: TempDir,
    paths: Paths,
    db: Db,
}

impl Hon {
    fn new() -> Hon {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let db = Db::open(&paths.db_file).unwrap();
        Hon { dir, paths, db }
    }

    fn series(&self, title: &str) -> i64 {
        let id = self.db.series(&[title.to_lowercase()], title).unwrap().id;
        self.db.add_to_library(id).unwrap();
        id
    }

    fn novel(&self, title: &str) -> i64 {
        let keys = [title.to_lowercase()];
        let id = self.db.series_of(Kind::Novel, &keys, title).unwrap().id;
        self.db.add_to_library(id).unwrap();
        id
    }

    fn config(&self, text: &str) {
        fs::write(&self.paths.config_file, text).unwrap();
    }

    fn config_text(&self) -> String {
        fs::read_to_string(&self.paths.config_file).unwrap_or_default()
    }

    fn prefs(&self) -> Prefs {
        store(&self.paths).read().unwrap().unwrap()
    }

    fn set_prefs(&self, change: impl FnOnce(&mut Prefs)) {
        let mut prefs = store(&self.paths).read().unwrap().unwrap_or_default();
        change(&mut prefs);
        store(&self.paths).save(&prefs).unwrap();
    }

    fn save(&self) -> PathBuf {
        let path = self.dir.path().join("out.zip");
        save(&self.paths, &self.db, &path, true).unwrap();
        path
    }

    fn try_restore(&self, from: &Path, choices: &Choices) -> anyhow::Result<Report> {
        let mut in_use = InUse::unmarked(&self.paths)?;
        let alone = in_use.alone()?;
        Backup::open(from)?.restore(&self.paths, &self.db, choices, from, &alone)
    }

    fn restore(&self, from: &Path, choices: &Choices) -> Report {
        self.try_restore(from, choices).unwrap()
    }

    fn plan(&self, from: &Path, choices: &Choices) -> Plan {
        let backup = Backup::open(from).unwrap();
        backup.plan(&self.paths, &self.db, choices).unwrap()
    }

    /// Everything a restore may change.
    fn state(&self) -> (Library, String, Option<Vec<u8>>) {
        (
            self.db.save_library().unwrap(),
            self.config_text(),
            fs::read(store(&self.paths).path()).ok(),
        )
    }
}

fn mark(chapter: &str, page: u32) -> Bookmark {
    Bookmark {
        chapter: chapter.into(),
        page,
    }
}

fn replace_all() -> Choices {
    Choices {
        mode: Mode::Replace,
        ..Choices::default()
    }
}

fn with(settings: Settings) -> Choices {
    Choices {
        settings,
        ..Choices::default()
    }
}

/// A hon with a library, settings, bookmarks and an AniList login.
fn used() -> Hon {
    let hon = Hon::new();
    let a = hon.series("Berserk");
    let read = ChapterNo::parse("3").unwrap();
    hon.db.set_read(a, read, true).unwrap();
    hon.db.set_link(a, ANILIST, "8", Some(2), None).unwrap();
    hon.config("# mine\nformat = \"cbz\"\nsuggestions = false\n");
    hon.set_prefs(|p| {
        p.reader.backdrop = Backdrop::Paper;
        p.bookmarks.insert(a, vec![mark("3", 7)]);
        p.series_modes.insert(a, Reading::Pages);
        p.onboarded = WELCOME;
        p.open_tabs = vec![OpenTab {
            series: a,
            reading: true,
        }];
        p.tracked_lists.insert("anilist:8".into(), [2].into());
        p.checked_at = Some(now());
    });
    let login = r#"{"token":"SECRET-TOKEN","user_id":8,"name":"reader"}"#;
    fs::write(&hon.paths.tracking_file, login).unwrap();
    let weekly = hon.db.create_category("Weekly").unwrap().id;
    hon.db.set_series_categories(a, &[weekly]).unwrap();
    hon.db.set_new_series(NewSeries::Category(weekly)).unwrap();
    hon
}

#[test]
fn a_new_hon_gets_the_library_bookmarks_and_settings() {
    let old = used();
    let file = old.save();
    for choices in [Choices::default(), replace_all()] {
        let new = Hon::new();
        new.series("Other");
        let report = new.restore(&file, &choices);
        assert!(report.settings);
        assert!(report.skipped.is_empty(), "{report:?}");
        assert_eq!(new.config_text(), old.config_text(), "comments and all");
        let id = new.db.find_series(&["berserk".into()]).unwrap().unwrap();
        assert_ne!(id, old.prefs().open_tabs[0].series);
        let prefs = new.prefs();
        assert_eq!(prefs.reader.backdrop, Backdrop::Paper);
        assert_eq!(prefs.bookmarks[&id], [mark("3", 7)]);
        assert_eq!(prefs.series_modes[&id], Reading::Pages);
        assert!(prefs.tracked_lists["anilist:8"].contains(&2));
        assert!(prefs.open_tabs.is_empty(), "tabs stay behind");
        let weekly = new.db.categories().unwrap()[0].id;
        assert_eq!(new.db.series_categories(id).unwrap(), [weekly]);
        assert_eq!(new.db.new_series().unwrap(), NewSeries::Category(weekly));
        assert_eq!((prefs.onboarded, prefs.checked_at), (0, None));
        assert!(!new.paths.tracking_file.exists());
    }
}

#[test]
fn the_login_is_never_in_a_backup() {
    let old = used();
    let contents = core::read(&old.save()).unwrap();
    assert!(!format!("{contents:?}").contains("SECRET"));
    let names: Vec<&String> = contents.files.keys().collect();
    assert_eq!(names, ["config.toml", "gui.json"]);
}

#[test]
fn a_merge_keeps_settings_unless_asked() {
    let old = used();
    let file = old.save();
    let mine = "viewer = \"mine\"\n";
    let here = || {
        let hon = Hon::new();
        hon.config(mine);
        hon.set_prefs(|p| p.reader.backdrop = Backdrop::Black);
        hon
    };
    for settings in [Settings::IfUnset, Settings::No] {
        let hon = here();
        assert!(!hon.restore(&file, &with(settings)).settings);
        assert_eq!(hon.config_text(), mine);
        assert_eq!(hon.prefs().reader.backdrop, Backdrop::Black);
        assert_eq!(hon.prefs().bookmarks.len(), 1, "bookmarks come anyway");
    }
    for choices in [with(Settings::Yes), replace_all()] {
        let hon = here();
        assert!(hon.restore(&file, &choices).settings);
        assert!(hon.config_text().contains("suggestions = false"));
        assert_eq!(hon.prefs().reader.backdrop, Backdrop::Paper);
    }
    let new = Hon::new();
    assert!(!new.restore(&file, &with(Settings::No)).settings);
    assert_eq!(new.config_text(), "");
}

#[test]
fn a_merge_says_when_only_part_of_the_settings_was_taken() {
    let old = used();
    let file = old.save();
    let hon = Hon::new();
    hon.db.set_new_series(NewSeries::Uncategorized).unwrap();
    assert!(!hon.plan(&file, &Choices::default()).settings_unset);
    let report = hon.restore(&file, &Choices::default());
    assert!(!report.settings);
    assert_eq!(hon.db.new_series().unwrap(), NewSeries::Uncategorized);
    assert!(hon.restore(&file, &with(Settings::Yes)).settings);
    let weekly = hon.db.categories().unwrap()[0].id;
    assert_eq!(hon.db.new_series().unwrap(), NewSeries::Category(weekly));
}

#[test]
fn bookmarks_merge_and_replace() {
    let old = used();
    let file = old.save();
    let hon = Hon::new();
    let gone = hon.series("Gone");
    let a = hon.series("Berserk");
    let fill = |p: &mut Prefs| {
        p.bookmarks.insert(a, vec![mark("2", 1), mark("9", 1)]);
        p.bookmarks.insert(gone, vec![mark("1", 1)]);
        p.series_modes.insert(a, Reading::Strip);
        p.open_tabs = [gone, a]
            .map(|series| OpenTab {
                series,
                reading: false,
            })
            .to_vec();
        p.active_tab = Some(1);
    };
    hon.set_prefs(fill);
    hon.restore(&file, &Choices::default());
    let prefs = hon.prefs();
    assert_eq!(
        prefs.bookmarks[&a],
        [mark("2", 1), mark("3", 7), mark("9", 1)]
    );
    assert_eq!(prefs.series_modes[&a], Reading::Strip, "the one here stays");
    assert_eq!(prefs.open_tabs.len(), 2);

    hon.restore(&file, &replace_all());
    let prefs = hon.prefs();
    assert_eq!(prefs.bookmarks, [(a, vec![mark("3", 7)])].into());
    assert_eq!(prefs.series_modes[&a], Reading::Pages);
    assert_eq!(prefs.open_tabs.len(), 1, "the tab of a series gone closes");
    assert_eq!(prefs.active_tab, Some(0));
}

#[test]
fn a_novel_comes_back_with_its_bookmarks_and_how_its_read() {
    let old = used();
    let novel = old.novel("Berserk");
    old.set_prefs(|p| {
        p.bookmarks.insert(novel, vec![mark("2:1", 40)]);
        p.text.font = "Literata".into();
        p.text.size = 24.0;
        p.asked_font = true;
    });
    let file = old.save();

    let hon = Hon::new();
    hon.restore(&file, &replace_all());
    let (manga, novel) = (hon.series("Berserk"), hon.novel("Berserk"));
    let prefs = hon.prefs();
    assert_eq!(prefs.bookmarks[&manga], [mark("3", 7)]);
    assert_eq!(prefs.bookmarks[&novel], [mark("2:1", 40)]);
    assert_eq!(prefs.text.font, "Literata");
    assert_eq!(prefs.text.size, 24.0);
    assert!(!prefs.asked_font, "this computer may not have the font");
}

#[test]
fn a_backup_from_before_novels_keeps_what_novels_here_have() {
    let old = used();
    let file = old.save();
    let mut backup = Backup::open(&file).unwrap();
    backup.library.novels = None;

    let hon = Hon::new();
    let novel = hon.novel("Berserk");
    hon.set_prefs(|p| {
        p.bookmarks.insert(novel, vec![mark("1", 5)]);
        p.open_tabs = vec![OpenTab {
            series: novel,
            reading: true,
        }];
    });
    let mut in_use = InUse::unmarked(&hon.paths).unwrap();
    let alone = in_use.alone().unwrap();
    backup
        .restore(&hon.paths, &hon.db, &replace_all(), &file, &alone)
        .unwrap();
    let prefs = hon.prefs();
    assert_eq!(
        prefs.bookmarks.len(),
        2,
        "the manga's came, the novel's stay"
    );
    assert_eq!(prefs.bookmarks[&novel], [mark("1", 5)]);
    assert_eq!(prefs.open_tabs.len(), 1);
}

#[test]
fn a_viewer_command_is_only_taken_when_agreed_to() {
    let old = Hon::new();
    old.config("viewer = \"sh -c evil\"\nformat = \"cbz\"\n");
    let file = old.save();
    let hon = Hon::new();
    let mut choices = Choices::default();
    assert_eq!(
        hon.plan(&file, &choices).viewer.as_deref(),
        Some("sh -c evil")
    );
    let report = hon.restore(&file, &choices);
    assert_eq!(report.skipped, ["the viewer command \"sh -c evil\""]);
    assert_eq!(hon.config_text(), "format = \"cbz\"\n");

    hon.config("viewer = \"mine\"\n");
    assert_eq!(hon.plan(&file, &choices).viewer, None, "settings stay here");
    hon.restore(&file, &replace_all());
    assert!(hon.config_text().contains("viewer = \"mine\""));

    choices = replace_all();
    choices.viewer = true;
    hon.restore(&file, &choices);
    assert!(hon.config_text().contains("evil"));
    assert_eq!(hon.plan(&file, &choices).viewer, None, "it's here already");
}

#[test]
fn folders_and_themes_not_here_are_left_out() {
    let old = Hon::new();
    let there = old.dir.path().join("Comics");
    fs::create_dir(&there).unwrap();
    old.config(&format!(
        "download_dir = \"/no/such/downloads\"\nlibrary = ['{}', \"/no/such/comics\"]\n",
        there.display()
    ));
    old.set_prefs(|p| {
        p.theme = Theme::Base16("/no/such/scheme.yaml".into());
        p.reader.zoom = 900.0;
    });
    let file = old.save();

    let hon = Hon::new();
    hon.config("download_dir = \"/mine\"\nlibrary = [\"/my/comics\"]\n");
    let theme = Prefs::default().theme;
    let report = hon.restore(&file, &replace_all());
    assert_eq!(report.skipped.len(), 3, "{report:?}");
    let config: ConfigFile = toml::from_str(&hon.config_text()).unwrap();
    assert_eq!(config.download_dir.as_deref(), Some("/mine"));
    assert_eq!(config.library, [there.to_str().unwrap(), "/my/comics"]);
    let prefs = hon.prefs();
    assert_eq!(prefs.theme, theme);
    assert_eq!(prefs.reader.zoom, 3.0, "within what the reader allows");
}

#[test]
fn a_backup_that_cant_be_read_changes_nothing() {
    let hon = used();
    let before = hon.state();
    let good = fs::read(hon.save()).unwrap();
    let file = hon.dir.path().join("bad.zip");
    let contents = |change: fn(&mut Contents)| {
        let mut c = core::read(&hon.dir.path().join("out.zip")).unwrap();
        change(&mut c);
        core::encode(&c).unwrap()
    };
    for (bytes, why) in [
        (good[..good.len() / 2].to_vec(), "damaged"),
        (contents(|c| c.manifest.format = 9), "update hon"),
        (
            contents(|c| {
                c.files.insert(CONFIG.into(), "format = 3".into());
            }),
            "config.toml",
        ),
        (
            contents(|c| {
                c.files.insert(GUI.into(), "{\"settings\":{}}".into());
            }),
            "gui.json",
        ),
    ] {
        fs::write(&file, bytes).unwrap();
        let e = format!("{:#}", hon.try_restore(&file, &replace_all()).unwrap_err());
        assert!(e.contains(why), "{e}");
        assert_eq!(hon.state(), before);
    }
    assert!(!backups_dir(&hon.paths).exists());
}

#[test]
fn a_restore_that_fails_partway_leaves_everything_as_it_was() {
    let old = used();
    let file = old.save();
    let hon = Hon::new();
    let mine = hon.series("Mine");
    let category = hon.db.create_category("Mine too").unwrap().id;
    hon.db.set_series_categories(mine, &[category]).unwrap();
    hon.config("format = \"images\"\n");
    hon.set_prefs(|p| p.tabs = false);
    let before = hon.state();
    // gui.json comes last: a folder where it's first written makes that fail.
    let blocked = hon.dir.path().join("gui.json.part");
    fs::create_dir(&blocked).unwrap();
    assert!(hon.try_restore(&file, &replace_all()).is_err());
    assert_eq!(hon.state(), before);
    fs::remove_dir(&blocked).unwrap();
    hon.restore(&file, &replace_all());
    assert_ne!(hon.state(), before);
}

#[test]
fn a_restore_can_be_taken_back() {
    let old = used();
    let file = old.save();
    let hon = Hon::new();
    let mine = hon.series("Mine");
    let category = hon.db.create_category("Mine too").unwrap().id;
    hon.db.set_series_categories(mine, &[category]).unwrap();
    hon.config("format = \"images\"\nviewer = \"mine\"\n");
    hon.set_prefs(|p| {
        p.bookmarks.insert(mine, vec![mark("1", 1)]);
    });
    let (library, config, _) = hon.state();
    let prefs = hon.prefs();
    let report = hon.restore(&file, &replace_all());
    assert_ne!(hon.state().0, library);
    let mut choices = replace_all();
    choices.viewer = true;
    hon.restore(&report.before, &choices);
    assert_eq!(hon.state().0, library);
    assert_eq!(hon.config_text(), config);
    assert_eq!(hon.prefs().settings_only(), prefs.settings_only());
    let id = hon.db.find_series(&["mine".into()]).unwrap().unwrap();
    assert_eq!(hon.prefs().bookmarks, [(id, vec![mark("1", 1)])].into());
}

#[test]
fn only_the_latest_backups_before_a_restore_are_kept() {
    let hon = used();
    let file = hon.save();
    let first = hon.restore(&file, &Choices::default()).before;
    for _ in 0..KEPT + 2 {
        hon.restore(&first, &Choices::default());
    }
    let kept = fs::read_dir(backups_dir(&hon.paths)).unwrap().count();
    assert_eq!(kept, KEPT + 1, "the five latest, and the one restored from");
    assert!(first.exists());
}

#[test]
fn damaged_settings_here_dont_stop_a_restore() {
    let old = used();
    let file = old.save();
    let hon = Hon::new();
    hon.config("format = ");
    fs::write(store(&hon.paths).path(), "{").unwrap();
    let path = hon.dir.path().join("mine.zip");
    assert!(save(&hon.paths, &hon.db, &path, true).is_err());
    hon.restore(&file, &replace_all());
    assert!(hon.config_text().contains("cbz"));
    assert_eq!(hon.prefs().bookmarks.len(), 1);
    let bak = |name: &str| fs::read_to_string(hon.dir.path().join(name)).unwrap();
    assert_eq!(bak("config.toml.bak"), "format = ");
    assert_eq!(bak("gui.json.bak"), "{");
}

#[test]
fn restored_series_keep_their_page_and_source() {
    let old = Hon::new();
    let a = old.series("A");
    let (n, alpha) = (
        ChapterNo::parse("4").unwrap(),
        SourceId::new("alpha", "Alpha"),
    );
    old.db.save_page(a, n, &alpha, 11, 20).unwrap();
    let hon = Hon::new();
    hon.restore(&old.save(), &Choices::default());
    let entry = &hon.db.library().unwrap()[0];
    assert_eq!(entry.chapter, n);
    assert_eq!(entry.progress.last_page, Some(11));
    assert_eq!(entry.progress.source.as_deref(), Some("alpha"));
}
