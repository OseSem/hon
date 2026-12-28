//! Backing hon up to a file and restoring one: the library from the database, `config.toml`
//! and the desktop app's `gui.json`. Both apps use this; hon-core has the file format and
//! the database's side.
//!
//! The AniList login, downloads and source plugins' code never go in. A backup may come from
//! anyone, so restoring one doesn't take its word for a command to run (`viewer`) or a repo
//! to install from: [`Backup::plan`] says what to ask the user first.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use hon_core::backup::{self as core, CONFIG, Contents, GUI, Library, Manifest, SavedRepo};
use hon_core::db::{Db, Ids, Mode, kind_of};
use hon_core::model::Kind;
use hon_core::plugins::runtime::display_text;
use hon_core::plugins::store::{Store, Wanted, network_path};
use serde::{Deserialize, Serialize};

use crate::config::{Config, ConfigFile, Paths, Setting, expand_home};
use crate::prefs::{self, Bookmark, Mode as Reading, Prefs, Source as Theme, sort_bookmarks};

mod lock;

pub use hon_core::db::Settings;
pub use lock::{Alone, InUse};

/// Backups made before a restore that are kept.
const KEPT: usize = 5;
const BEFORE: &str = "before-restore-";

/// `gui.json` as a backup has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Gui {
    /// Only what's picked in the settings; see [`Prefs::settings_only`].
    settings: Prefs,
    /// By the manga's primary key.
    series: BTreeMap<String, SeriesPrefs>,
    /// The same for the novels, which may have the keys of manga.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    novels: BTreeMap<String, SeriesPrefs>,
    /// AniList entries already taken into the library once.
    tracked_lists: BTreeMap<String, BTreeSet<i64>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct SeriesPrefs {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    bookmarks: Vec<Bookmark>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<Reading>,
}

/// A backup that was read and checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Backup {
    pub manifest: Manifest,
    library: Library,
    config: Option<String>,
    gui: Option<Gui>,
}

/// What the user picked for a restore.
#[derive(Debug, Clone, Default)]
pub struct Choices {
    pub mode: Mode,
    pub settings: Settings,
    /// Take the backup's `viewer`, a command hon runs.
    pub viewer: bool,
}

impl Choices {
    fn takes(&self, unset: bool) -> bool {
        self.settings.takes(self.mode, unset)
    }
}

/// What to ask the user before restoring, and what can't be had on this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// The backup's `viewer`, when it isn't the one here already.
    pub viewer: Option<String>,
    pub repos: Vec<RepoAsk>,
    /// Repos that can't be added here, and why.
    pub unavailable: Vec<(String, String)>,
    /// This hon has no settings of its own.
    pub settings_unset: bool,
}

/// A repo to add when it's `new`, and the sources to install from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoAsk {
    pub repo: SavedRepo,
    pub new: bool,
}

/// What a restore did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The backup of how things were.
    pub before: PathBuf,
    /// Whether all the settings the backup has were taken, not kept as they were here.
    pub settings: bool,
    /// What was left out, a line each.
    pub skipped: Vec<String>,
}

/// The name a backup made now gets.
pub fn default_name() -> String {
    format!(
        "hon-backup-{}.zip",
        jiff::ZonedDateTime::now().strftime("%Y-%m-%d")
    )
}

/// Backs hon up to `path`. An existing file is refused unless `overwrite`.
pub fn save(paths: &Paths, db: &Db, path: &Path, overwrite: bool) -> anyhow::Result<Backup> {
    let backup = Backup {
        manifest: Manifest::new(),
        library: db.save_library()?,
        config: current_config(paths)?.map(|(text, _)| text),
        gui: match store(paths).read()? {
            Some(prefs) => Some(save_gui(prefs, &db.series_keys()?)),
            None => None,
        },
    };
    backup.write(path, overwrite)?;
    Ok(backup)
}

/// As [`save`], into the folder of backups made before a restore. A settings file that's
/// damaged doesn't stop it, since a restore may be how it gets fixed.
fn save_before(paths: &Paths, db: &Db) -> anyhow::Result<PathBuf> {
    let backup = Backup {
        manifest: Manifest::new(),
        library: db.save_library()?,
        config: current_config(paths).ok().flatten().map(|(text, _)| text),
        gui: match store(paths).read() {
            Ok(Some(prefs)) => Some(save_gui(prefs, &db.series_keys()?)),
            _ => None,
        },
    };
    let dir = backups_dir(paths);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let stamp = jiff::ZonedDateTime::now().strftime("%Y-%m-%d-%H%M%S%.3f");
    let path = dir.join(format!("{BEFORE}{stamp}.zip"));
    backup.write(&path, false)?;
    Ok(path)
}

/// Deletes the oldest backups made before a restore, but never `keep`.
fn prune(paths: &Paths, keep: &Path) {
    let Ok(entries) = fs::read_dir(backups_dir(paths)) else {
        return;
    };
    let mut made: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(BEFORE) && name.ends_with(".zip")
        })
        .map(|e| e.path())
        .collect();
    made.sort();
    let keep = keep.canonicalize().ok();
    for old in made.iter().rev().skip(KEPT) {
        if keep.is_none() || old.canonicalize().ok() != keep {
            let _ = fs::remove_file(old);
        }
    }
}

fn backups_dir(paths: &Paths) -> PathBuf {
    paths.db_file.with_file_name("backups")
}

fn store(paths: &Paths) -> prefs::Store {
    prefs::Store::new(paths.db_file.parent().unwrap_or(Path::new("")))
}

/// `config.toml` as it is and as it reads; `None` when there's none.
fn current_config(paths: &Paths) -> anyhow::Result<Option<(String, ConfigFile)>> {
    let path = &paths.config_file;
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let file = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(Some((text, file)))
}

fn save_gui(prefs: Prefs, keys: &HashMap<i64, String>) -> Gui {
    let settings = prefs.settings_only();
    let mut by_id: BTreeMap<i64, SeriesPrefs> = BTreeMap::new();
    for (id, marks) in prefs.bookmarks {
        by_id.entry(id).or_default().bookmarks = marks;
    }
    for (id, mode) in prefs.series_modes {
        by_id.entry(id).or_default().mode = Some(mode);
    }
    let (mut series, mut novels) = (BTreeMap::new(), BTreeMap::new());
    for (id, prefs) in by_id {
        if let Some(key) = keys.get(&id) {
            let of = match kind_of(id) {
                Kind::Manga => &mut series,
                Kind::Novel => &mut novels,
            };
            of.insert(key.clone(), prefs);
        }
    }
    Gui {
        settings,
        series,
        novels,
        tracked_lists: prefs.tracked_lists,
    }
}

impl Backup {
    /// Reads the backup at `path` and checks all of it. Changes nothing.
    pub fn open(path: &Path) -> anyhow::Result<Backup> {
        let Contents {
            manifest,
            library,
            mut files,
        } = core::read(path)?;
        let damaged = |name: &str| {
            format!(
                "can't restore {}: hon {} can't read the {name} in it, made by hon {}",
                path.display(),
                env!("CARGO_PKG_VERSION"),
                display_text(&manifest.hon),
            )
        };
        let config = files.remove(CONFIG);
        if let Some(text) = &config {
            toml::from_str::<ConfigFile>(text).with_context(|| damaged(CONFIG))?;
        }
        let gui = files
            .remove(GUI)
            .map(|text| read_gui(&text))
            .transpose()
            .with_context(|| damaged(GUI))?;
        Ok(Backup {
            manifest,
            library,
            config,
            gui,
        })
    }

    fn write(&self, path: &Path, overwrite: bool) -> anyhow::Result<()> {
        let mut files = BTreeMap::new();
        if let Some(text) = &self.config {
            files.insert(CONFIG.to_string(), text.clone());
        }
        if let Some(gui) = &self.gui {
            files.insert(GUI.to_string(), serde_json::to_string_pretty(gui)?);
        }
        let bytes = core::encode(&Contents {
            manifest: self.manifest.clone(),
            library: self.library.clone(),
            files,
        })?;
        core::write(path, &bytes, overwrite)
    }

    /// "110 series, 3 sources", for a line about the backup.
    pub fn summary(&self) -> String {
        let sources: usize = self.library.repos.iter().map(|r| r.sources.len()).sum();
        let s = if sources == 1 { "" } else { "s" };
        format!("{}, {sources} source{s}", self.series_count())
    }

    /// "110 series".
    pub fn series_count(&self) -> String {
        format!("{} series", self.library.all_series().count())
    }

    /// The day it was made, as "14 Dec 2026".
    pub fn made(&self) -> String {
        jiff::Timestamp::from_second(self.manifest.created_at)
            .map(|t| {
                t.to_zoned_datetime(jiff::tz::TimeZone::system())
                    .strftime("%-d %b %Y")
                    .to_string()
            })
            .unwrap_or_else(|_| "an unknown day".into())
    }

    /// Whether any series in it is linked to a tracker.
    pub fn has_links(&self) -> bool {
        self.library.all_series().any(|s| !s.links.is_empty())
    }

    /// Whether it has any settings to restore.
    pub fn has_settings(&self) -> bool {
        self.config.is_some() || self.gui.is_some() || self.library.has_settings()
    }

    /// What to ask before restoring with `choices`. Changes nothing, and fetches nothing.
    pub fn plan(&self, paths: &Paths, db: &Db, choices: &Choices) -> anyhow::Result<Plan> {
        let mut plan = Plan {
            settings_unset: config_unset(paths) && gui_unset(paths) && !db.has_settings()?,
            ..Plan::default()
        };
        if choices.takes(config_unset(paths)) {
            let ours = current_config(paths).ok().flatten();
            let ours = ours.and_then(|(_, c)| c.viewer);
            plan.viewer = self.viewer()?.filter(|v| Some(v) != ours.as_ref());
        }
        let plugins = Store::new(db, &paths.plugins_dir);
        for saved in &self.library.repos {
            match plugins.wanted(saved)? {
                Wanted::Nothing => {}
                Wanted::Install { repo, new } => plan.repos.push(RepoAsk { repo, new }),
                Wanted::Unavailable(why) => {
                    plan.unavailable.push((display_text(&saved.location), why))
                }
            }
        }
        Ok(plan)
    }

    fn viewer(&self) -> anyhow::Result<Option<String>> {
        let Some(text) = &self.config else {
            return Ok(None);
        };
        Ok(toml::from_str::<ConfigFile>(text)?.viewer)
    }

    /// Restores the library, bookmarks and settings: all of it, or nothing when it fails.
    /// How things were is backed up first. `from` is where the backup is. The repos in it
    /// are left for [`Store::install_saved`], once the user has agreed to them.
    pub fn restore(
        &self,
        paths: &Paths,
        db: &Db,
        choices: &Choices,
        from: &Path,
        _alone: &Alone<'_>,
    ) -> anyhow::Result<Report> {
        let before = save_before(paths, db).context("backing up what's here first")?;
        let mut skipped = Vec::new();
        let mut files = Vec::new();

        let takes_config = choices.takes(config_unset(paths));
        if let Some(text) = self.config.as_ref().filter(|_| takes_config) {
            let ours = current_config(paths);
            let damaged = ours.is_err();
            let ours = ours.ok().flatten().map(|(_, c)| c).unwrap_or_default();
            let text = restored_config(text, &ours, choices, &mut skipped)?;
            files.push(NewFile {
                path: paths.config_file.clone(),
                bytes: text.into_bytes(),
                damaged,
            });
        }
        let takes_gui = choices.takes(gui_unset(paths));
        let settings = (takes_config || self.config.is_none())
            && (takes_gui || self.gui.is_none())
            && (choices.takes(!db.has_settings()?) || !self.library.has_settings());

        let roots = Config::load(paths)
            .map(|c| c.local_roots())
            .unwrap_or_default();
        let restore = db.restore_library(&self.library, choices.mode, choices.settings, &roots)?;
        let ours = store(paths).read();
        let damaged = ours.is_err();
        let ours = ours.ok().flatten();
        if self.gui.is_some() || ours.is_some() {
            let prefs = self.restored_prefs(
                ours.clone().unwrap_or_default(),
                &restore.ids,
                choices.mode,
                takes_gui,
                paths,
                &mut skipped,
            );
            if ours.as_ref() != Some(&prefs) {
                files.push(NewFile {
                    path: store(paths).path().to_path_buf(),
                    bytes: serde_json::to_vec_pretty(&prefs)?,
                    damaged,
                });
            }
        }

        let written = write_all(&files)?;
        if let Err(e) = restore.commit() {
            written.undo();
            return Err(e);
        }
        prune(paths, from);
        Ok(Report {
            before,
            settings,
            skipped,
        })
    }

    fn restored_prefs(
        &self,
        ours: Prefs,
        ids: &Ids,
        mode: Mode,
        settings: bool,
        paths: &Paths,
        skipped: &mut Vec<String>,
    ) -> Prefs {
        let mut prefs = ours;
        // A backup from before novels leaves the ones here, so what's kept for them too.
        let stays = |id: &i64| self.library.novels.is_none() && kind_of(*id) == Kind::Novel;
        if mode == Mode::Replace {
            let restored: BTreeSet<i64> = ids.values().copied().collect();
            let kept = |id: &i64| restored.contains(id) || stays(id);
            let shown = prefs
                .active_tab
                .and_then(|i| prefs.open_tabs.get(i))
                .map(|t| t.series);
            prefs.bookmarks.retain(|id, _| kept(id));
            prefs.series_modes.retain(|id, _| kept(id));
            prefs.open_tabs.retain(|t| kept(&t.series));
            prefs.active_tab = prefs.open_tabs.iter().position(|t| Some(t.series) == shown);
        }
        let Some(gui) = &self.gui else {
            return prefs;
        };
        if mode == Mode::Replace {
            prefs.bookmarks.retain(|id, _| stays(id));
            prefs.series_modes.retain(|id, _| stays(id));
            prefs.tracked_lists.clear();
        }
        let manga = gui.series.iter().map(|(key, s)| (Kind::Manga, key, s));
        let novels = gui.novels.iter().map(|(key, s)| (Kind::Novel, key, s));
        for (kind, key, theirs) in manga.chain(novels) {
            let Some(&id) = ids.get(&(kind, key.clone())) else {
                continue;
            };
            if let Some(mode) = theirs.mode {
                prefs.series_modes.entry(id).or_insert(mode);
            }
            if theirs.bookmarks.is_empty() {
                continue;
            }
            let marks = prefs.bookmarks.entry(id).or_default();
            for mark in &theirs.bookmarks {
                if !marks.contains(mark) {
                    marks.push(mark.clone());
                }
            }
            sort_bookmarks(marks);
        }
        for (account, seen) in &gui.tracked_lists {
            prefs
                .tracked_lists
                .entry(account.clone())
                .or_default()
                .extend(seen);
        }
        if settings {
            let theme = prefs.theme.clone();
            prefs = prefs.with_settings_of(&gui.settings);
            if prefs.theme != theme && !theme_here(&prefs.theme, paths) {
                skipped.push(match &prefs.theme {
                    Theme::Base16(path) => format!(
                        "the theme {} isn't on this computer",
                        display_text(&path.display().to_string())
                    ),
                    _ => "the theme.toml the look came from isn't on this computer".into(),
                });
                prefs.theme = theme;
            }
        }
        prefs
    }
}

fn read_gui(text: &str) -> anyhow::Result<Gui> {
    let mut gui: Gui = serde_json::from_str(text)?;
    let series = gui.series.values().chain(gui.novels.values());
    let marks = series.flat_map(|s| &s.bookmarks);
    for mark in marks {
        if mark.chapter.len() > 32 || mark.chapter.chars().any(char::is_control) {
            bail!("a bookmark has an invalid chapter");
        }
    }
    gui.settings = gui.settings.settings_only();
    gui.settings.reader = gui.settings.reader.in_range();
    gui.settings.text = gui.settings.text.clamped();
    Ok(gui)
}

/// Whether `config.toml` sets nothing. One that can't be read isn't unset.
fn config_unset(paths: &Paths) -> bool {
    match fs::read_to_string(&paths.config_file) {
        Ok(text) => text.parse::<toml::Table>().is_ok_and(|t| t.is_empty()),
        Err(e) => e.kind() == ErrorKind::NotFound,
    }
}

/// Whether the desktop app's settings are still as they come.
fn gui_unset(paths: &Paths) -> bool {
    store(paths)
        .read()
        .is_ok_and(|p| p.is_none_or(|p| p.settings_only() == Prefs::default()))
}

/// The backup's `config.toml` for this computer: without a `viewer` that wasn't agreed to,
/// and with the folders here in place of ones that aren't.
fn restored_config(
    text: &str,
    ours: &ConfigFile,
    choices: &Choices,
    skipped: &mut Vec<String>,
) -> anyhow::Result<String> {
    let theirs: ConfigFile = toml::from_str(text)?;
    let mut doc: toml_edit::DocumentMut = text.parse()?;
    if let Some(viewer) = theirs.viewer.filter(|v| ours.viewer.as_ref() != Some(v))
        && !choices.viewer
    {
        skipped.push(format!("the viewer command \"{}\"", display_text(&viewer)));
        Setting::Viewer(ours.viewer.clone()).put(&mut doc);
    }
    if let Some(dir) = theirs.download_dir
        && ours.download_dir.as_ref() != Some(&dir)
        && !folder_here(&dir)
    {
        skipped.push(format!(
            "the download folder {} isn't on this computer",
            display_text(&dir)
        ));
        Setting::DownloadDir(ours.download_dir.clone()).put(&mut doc);
    }
    let (mut library, gone): (Vec<String>, Vec<String>) = theirs
        .library
        .iter()
        .cloned()
        .partition(|dir| ours.library.contains(dir) || folder_here(dir));
    for dir in &gone {
        skipped.push(format!(
            "the library folder {} isn't on this computer",
            display_text(dir)
        ));
    }
    if choices.mode == Mode::Merge || !gone.is_empty() {
        for dir in &ours.library {
            if !library.contains(dir) {
                library.push(dir.clone());
            }
        }
    }
    if library != theirs.library {
        Setting::Library(library).put(&mut doc);
    }
    let text = doc.to_string();
    toml::from_str::<ConfigFile>(&text).context("the restored config.toml wouldn't load")?;
    Ok(text)
}

fn folder_here(dir: &str) -> bool {
    !network_path(dir) && expand_home(dir).is_ok_and(|dir| dir.is_absolute() && dir.is_dir())
}

fn theme_here(theme: &Theme, paths: &Paths) -> bool {
    match theme {
        Theme::Base16(path) => {
            !network_path(&path.to_string_lossy()) && path.is_absolute() && path.is_file()
        }
        Theme::File => paths.config_file.with_file_name("theme.toml").is_file(),
        _ => true,
    }
}

struct NewFile {
    path: PathBuf,
    bytes: Vec<u8>,
    /// What's there can't be read: it's kept beside as `.bak`.
    damaged: bool,
}

/// Files written over, and what they held.
struct Written(Vec<(PathBuf, Option<Vec<u8>>)>);

impl Written {
    fn undo(self) {
        for (path, old) in self.0 {
            let undone = match old {
                Some(bytes) => replace(&path, &bytes),
                None => fs::remove_file(&path),
            };
            if let Err(e) = undone {
                eprintln!("warning: couldn't put {} back: {e}", path.display());
            }
        }
    }
}

/// Writes every file, or leaves them all as they were.
fn write_all(files: &[NewFile]) -> anyhow::Result<Written> {
    let mut written = Written(Vec::new());
    for file in files {
        let path = &file.path;
        let one = || -> std::io::Result<Option<Vec<u8>>> {
            let old = match fs::read(path) {
                Ok(bytes) => Some(bytes),
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            if file.damaged && old.is_some() {
                let mut bak = path.as_os_str().to_owned();
                bak.push(".bak");
                fs::copy(path, bak)?;
            }
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            replace(path, &file.bytes)?;
            Ok(old)
        };
        match one() {
            Ok(old) => written.0.push((path.clone(), old)),
            Err(e) => {
                written.undo();
                return Err(e).with_context(|| format!("writing {}", path.display()));
            }
        }
    }
    Ok(written)
}

/// Written beside and renamed over, so a crash leaves the old file whole.
fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    fs::write(&part, bytes)?;
    fs::rename(&part, path).inspect_err(|_| {
        let _ = fs::remove_file(&part);
    })
}

#[cfg(test)]
mod tests;
