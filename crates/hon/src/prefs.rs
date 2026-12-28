//! The desktop app's preferences, kept in `gui.json` next to hon's database: how the reader
//! shows pages, how the library is sorted and shown, bookmarked pages, and how hon looks.
//! They're here, not in hon-gui, so `hon backup` and `hon restore` read and write them too.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use hon_core::model::ChapterNo;
use serde::{Deserialize, Serialize};

/// The look chosen in the settings. Saved in `gui.json` as `"theme": "omarchy"`, or
/// `"theme": { "base16": "/path/scheme.yaml" }`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// hon's near-black.
    Dark,
    /// Finder's graphite.
    Graphite,
    Light,
    /// The first of Omarchy, KDE or the desktop's light/dark and accent that's there.
    System,
    Omarchy,
    Pywal,
    Base16(PathBuf),
    Kde,
    /// The desktop's light or dark mode and accent color, on any system.
    Desktop,
    /// `theme.toml` beside `config.toml`, which matugen, wallust, tinty or Stylix can write.
    File,
}

impl Default for Source {
    fn default() -> Source {
        if cfg!(target_os = "macos") {
            Source::Graphite
        } else {
            Source::Dark
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Pages stacked top to bottom, scrolled through.
    #[default]
    Strip,
    /// One page (or two) at a time, turned with keys or clicks.
    Pages,
}

/// How G shows the magnifying glass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Magnifier {
    /// Press G to show it, again to hide it.
    #[default]
    Toggle,
    /// It shows while G is held down.
    Hold,
}

/// What's behind the pages in the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backdrop {
    /// The background of the look in use; "Look" in the settings.
    #[default]
    Ink,
    Black,
    Gray,
    Paper,
}

/// How a page fits the window in page mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    /// The whole page on screen.
    #[default]
    Page,
    /// As wide as the window, scrolled when taller.
    Width,
    /// As tall as the window, scrolled sideways when wider.
    Height,
    /// One image pixel to one screen point, scrolled both ways.
    Original,
}

/// Where clicks on a page go: back, forward, or to the bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Zones {
    /// Left and right thirds turn; the middle shows the bars.
    #[default]
    Edges,
    /// Left column and top middle go back; right column and bottom middle go forward.
    LShape,
    /// The left third goes back; the rest goes forward, but its top shows the bars.
    Kindle,
    /// Clicks only show or hide the bars.
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    /// Turn pages right to left, as printed manga reads.
    pub right_to_left: bool,
    /// Strip width as a multiple of the default.
    pub zoom: f32,
    /// Show two pages side by side in page mode.
    pub two_pages: bool,
    /// Show the page thumbnails beside the reader.
    pub thumbnails: bool,
    pub backdrop: Backdrop,
    pub fit: Fit,
    /// Space between pages in the strip.
    pub gaps: bool,
    /// Read on into the next chapter, and back into the one before: in the strip by
    /// scrolling past a break between them, in page mode by turning past the last page.
    pub continuous: bool,
    pub zones: Zones,
    /// Swap what the left and right zones do.
    pub invert_zones: bool,
    /// A click where the layout shows the bars hides or shows them; off, it does nothing.
    pub click_bars: bool,
    /// How G shows the magnifying glass.
    pub magnifier: Magnifier,
    /// Show the page number over the page while the bars are hidden.
    pub page_number: bool,
    /// 0.3 (dim) to 1 (as is).
    pub brightness: f32,
    /// 0 (none) to 1 (strong): a warm tint for reading at night.
    pub warmth: f32,
    /// Auto-scroll speed in the strip, in points per second.
    pub scroll_speed: f32,
    pub crop: bool,
    /// -1 to 1.
    pub contrast: f32,
    pub greyscale: bool,
    pub invert: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            mode: Mode::Strip,
            right_to_left: true,
            zoom: 1.0,
            two_pages: false,
            thumbnails: false,
            backdrop: Backdrop::Ink,
            fit: Fit::Page,
            gaps: false,
            continuous: true,
            zones: Zones::Edges,
            magnifier: Magnifier::Toggle,
            invert_zones: false,
            click_bars: true,
            page_number: true,
            brightness: 1.0,
            warmth: 0.0,
            scroll_speed: 120.0,
            crop: false,
            contrast: 0.0,
            greyscale: false,
            invert: false,
        }
    }
}

impl Settings {
    /// These settings within the ranges the reader's sliders keep to.
    pub fn in_range(self) -> Settings {
        Settings {
            zoom: self.zoom.clamp(0.4, 3.0),
            brightness: self.brightness.clamp(0.3, 1.0),
            warmth: self.warmth.clamp(0.0, 1.0),
            scroll_speed: self.scroll_speed.clamp(20.0, 1200.0),
            contrast: self.contrast.clamp(-1.0, 1.0),
            ..self
        }
    }
}

/// The space beside a novel's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Margins {
    Narrow,
    #[default]
    Medium,
    Wide,
}

/// The space between a novel's paragraphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gap {
    #[default]
    None,
    Small,
    Large,
}

/// What a novel is printed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Paper {
    /// The colors of the look in use.
    #[default]
    App,
    Black,
    White,
    Sepia,
}

pub const TEXT_SIZES: std::ops::RangeInclusive<f32> = 12.0..=32.0;
pub const LINE_HEIGHTS: std::ops::RangeInclusive<f32> = 1.2..=2.2;
pub const SPEECH_RATES: std::ops::RangeInclusive<f32> = 0.5..=3.0;

/// How novels are read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextSettings {
    /// One long column to scroll, or pages to turn.
    pub mode: Mode,
    /// In points.
    pub size: f32,
    /// As a multiple of the size.
    pub line_height: f32,
    pub margins: Margins,
    pub gap: Gap,
    /// A font family's name; one that isn't there falls back to a serif that is.
    pub font: String,
    /// Start each paragraph a little in from the left.
    pub indent: bool,
    pub two_pages: bool,
    pub paper: Paper,
    /// Auto-scroll speed, in points per second.
    pub scroll_speed: f32,
    /// How fast it's read aloud, as a multiple of the voice's own speed.
    pub speech_rate: f32,
    /// The voice that reads aloud; `None` is the system's.
    pub voice: Option<String>,
}

impl Default for TextSettings {
    fn default() -> TextSettings {
        TextSettings {
            mode: Mode::Strip,
            size: 17.0,
            line_height: 1.6,
            margins: Margins::Medium,
            gap: Gap::None,
            font: "Literata".into(),
            indent: true,
            two_pages: true,
            paper: Paper::App,
            scroll_speed: 40.0,
            speech_rate: 1.0,
            voice: None,
        }
    }
}

impl TextSettings {
    /// The settings with every number inside its range, as one typed into `gui.json` may
    /// not be.
    pub fn clamped(mut self) -> TextSettings {
        let into = |v: f32, r: std::ops::RangeInclusive<f32>, or: f32| match v.is_finite() {
            true => v.clamp(*r.start(), *r.end()),
            false => or,
        };
        self.size = into(self.size, TEXT_SIZES, 17.0);
        self.line_height = into(self.line_height, LINE_HEIGHTS, 1.6);
        self.scroll_speed = into(self.scroll_speed, 5.0..=400.0, 40.0);
        self.speech_rate = into(self.speech_rate, SPEECH_RATES, 1.0);
        self
    }
}

/// A bookmarked page: the chapter's number as shown, and the 0-based page, or in a novel
/// the paragraph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub chapter: String,
    pub page: u32,
}

impl Bookmark {
    fn key(&self) -> (Option<ChapterNo>, u32) {
        (ChapterNo::parse_key(&self.chapter), self.page)
    }
}

/// Adds the bookmark, or removes it when it's there. Keeps them in reading order.
pub fn toggle_bookmark(marks: &mut Vec<Bookmark>, mark: Bookmark) {
    if let Some(i) = marks.iter().position(|m| *m == mark) {
        marks.remove(i);
        return;
    }
    marks.push(mark);
    sort_bookmarks(marks);
}

/// Puts the bookmarks in reading order.
pub fn sort_bookmarks(marks: &mut [Bookmark]) {
    marks.sort_by_key(|m| {
        let (chapter, page) = m.key();
        (chapter.is_none(), chapter, page)
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Recent,
    Title,
    Progress,
}

/// What the library shows of each shelf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shows {
    #[default]
    All,
    Manga,
    Novels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    #[default]
    Covers,
    List,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub reader: Settings,
    /// How novels are read.
    pub text: TextSettings,
    /// Whether to download Literata was answered.
    pub asked_font: bool,
    pub sort: Sort,
    pub shows: Shows,
    pub view: View,
    /// Look covers up on AniList.
    pub covers: bool,
    /// Bookmarked pages by series id.
    pub bookmarks: BTreeMap<i64, Vec<Bookmark>>,
    /// How each series read so far is shown, strip or pages, by series id: manga in pages
    /// and manhwa in a strip, say. `reader.mode` is for a series not in here yet.
    pub series_modes: BTreeMap<i64, Mode>,
    /// Read series in tabs, instead of in place of the one open.
    pub tabs: bool,
    /// The tabs open when hon last closed, to open again.
    pub open_tabs: Vec<OpenTab>,
    /// The tab shown then; `None` for the library.
    pub active_tab: Option<usize>,
    /// Starting hon-gui again, or opening a file with it, goes to the window already open.
    pub one_window: bool,
    /// Where hon's colors come from.
    pub theme: Source,
    /// Each series brings its cover's color to its page and the reader.
    pub cover_colors: bool,
    /// The whole window on Liquid Glass, on macOS.
    pub glass: bool,
    /// The welcome version last finished; 0 shows it. A `gui.json` from before it existed
    /// counts as finished, since whoever wrote it has set hon up already.
    #[serde(default = "welcomed")]
    pub onboarded: u32,
    /// The welcome step to come back to, when hon was closed partway through it.
    pub welcome_step: u8,
    /// The tracker entries already taken into the library, by `tracker:account`: one
    /// taken out of the library afterwards stays out.
    pub tracked_lists: BTreeMap<String, BTreeSet<i64>>,
    /// Look for new chapters of the library's series when hon starts.
    pub check_on_start: bool,
    /// Unix seconds of the last finished look for new chapters.
    pub checked_at: Option<i64>,
    /// Look for a newer hon-gui when hon starts.
    pub check_version: bool,
}

/// Bumped when the welcome gains a step everyone should see.
pub const WELCOME: u32 = 1;

fn welcomed() -> u32 {
    WELCOME
}

/// A tab as it's saved: its series, and whether the reader was open in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenTab {
    pub series: i64,
    pub reading: bool,
}

impl Default for Prefs {
    fn default() -> Prefs {
        Prefs {
            reader: Settings::default(),
            text: TextSettings::default(),
            asked_font: false,
            sort: Sort::Recent,
            shows: Shows::All,
            view: View::Covers,
            covers: true,
            bookmarks: BTreeMap::new(),
            series_modes: BTreeMap::new(),
            tabs: true,
            open_tabs: Vec::new(),
            active_tab: None,
            one_window: true,
            theme: Source::default(),
            cover_colors: true,
            glass: cfg!(target_os = "macos"),
            onboarded: 0,
            welcome_step: 0,
            tracked_lists: BTreeMap::new(),
            check_on_start: true,
            checked_at: None,
            check_version: true,
        }
    }
}

impl Prefs {
    /// These preferences with the settings of `other`: what's picked in the settings and the
    /// reader, and none of the bookmarks, tabs, welcome or other things hon remembers.
    pub fn with_settings_of(self, other: &Prefs) -> Prefs {
        Prefs {
            bookmarks: self.bookmarks,
            series_modes: self.series_modes,
            open_tabs: self.open_tabs,
            active_tab: self.active_tab,
            onboarded: self.onboarded,
            welcome_step: self.welcome_step,
            tracked_lists: self.tracked_lists,
            checked_at: self.checked_at,
            // The font is a setting; whether it was downloaded is up to this computer.
            asked_font: self.asked_font,
            ..other.clone()
        }
    }

    /// The settings on their own, with everything else as in a new hon-gui.
    pub fn settings_only(&self) -> Prefs {
        Prefs::default().with_settings_of(self)
    }
}

pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn new(dir: &Path) -> Store {
        Store {
            path: dir.join("gui.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The saved preferences; the defaults when there are none or they don't parse. A file
    /// that doesn't parse is moved to `gui.json.bak` first, so the next save can't erase
    /// the bookmarks and tabs in it.
    pub fn load(&self) -> Prefs {
        let Ok(bytes) = std::fs::read(&self.path) else {
            return Prefs::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            let _ = std::fs::rename(&self.path, self.path.with_extension("json.bak"));
            Prefs::default()
        })
    }

    /// The saved preferences; `None` when there are none. Unlike `load`, a file that doesn't
    /// parse is an error, and stays where it is.
    pub fn read(&self) -> anyhow::Result<Option<Prefs>> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.path.display())),
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .with_context(|| format!("{} is damaged", self.path.display()))
    }

    /// Written beside and renamed over, so a crash mid-write leaves the old file whole.
    pub fn save(&self, prefs: &Prefs) -> anyhow::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(prefs)?)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_novels_bookmarks_are_in_order_of_volume() {
        let mark = |chapter: &str, page| Bookmark {
            chapter: chapter.into(),
            page,
        };
        let mut marks = Vec::new();
        for m in [mark("2:1", 4), mark("?", 0), mark("1:9", 0), mark("2:1", 1)] {
            toggle_bookmark(&mut marks, m);
        }
        let order = [mark("1:9", 0), mark("2:1", 1), mark("2:1", 4), mark("?", 0)];
        assert_eq!(marks, order);
    }

    #[test]
    fn prefs_round_trip_and_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        assert_eq!(store.load(), Prefs::default());
        let mut changed = Prefs::default();
        changed.reader.mode = Mode::Pages;
        changed.reader.backdrop = Backdrop::Gray;
        changed.reader.zones = Zones::LShape;
        changed.reader.fit = Fit::Original;
        changed.sort = Sort::Title;
        changed.tabs = false;
        changed.open_tabs = vec![OpenTab {
            series: 7,
            reading: true,
        }];
        changed.active_tab = Some(0);
        changed.theme = Source::Base16("/schemes/gruvbox.yaml".into());
        changed.cover_colors = false;
        changed.series_modes.insert(7, Mode::Pages);
        changed.welcome_step = 3;
        changed.bookmarks.insert(
            7,
            vec![Bookmark {
                chapter: "12".into(),
                page: 4,
            }],
        );
        store.save(&changed).unwrap();
        assert_eq!(store.load(), changed);
        std::fs::write(
            dir.path().join("gui.json"),
            r#"{"reader":{"mode":"pages"},"view":"list"}"#,
        )
        .unwrap();
        let partial = store.load();
        assert_eq!(partial.reader.mode, Mode::Pages);
        assert!(partial.reader.right_to_left);
        assert!(partial.reader.page_number);
        assert!(
            partial.reader.continuous,
            "chapters follow on unless turned off"
        );
        assert_eq!(partial.reader.brightness, 1.0);
        assert_eq!(partial.view, View::List);
        assert!(partial.covers);
        assert!(partial.tabs, "tabs are on unless turned off");
        assert_eq!(
            partial.onboarded, WELCOME,
            "a gui.json from before means set up already"
        );
        assert_eq!(
            Prefs::default().onboarded,
            0,
            "a first start shows the welcome"
        );
    }

    #[test]
    fn the_theme_saves_as_a_word_or_a_path() {
        assert_eq!(
            serde_json::to_string(&Source::Omarchy).unwrap(),
            "\"omarchy\""
        );
        let base16 = Source::Base16("/s/gruvbox.yaml".into());
        let json = serde_json::to_string(&base16).unwrap();
        assert_eq!(json, r#"{"base16":"/s/gruvbox.yaml"}"#);
        assert_eq!(serde_json::from_str::<Source>(&json).unwrap(), base16);
    }

    #[test]
    fn unreadable_prefs_are_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        std::fs::write(store.path(), b"{\"bookmarks\": tru").unwrap();
        assert_eq!(store.load(), Prefs::default());
        let kept = std::fs::read(dir.path().join("gui.json.bak")).unwrap();
        assert_eq!(kept, b"{\"bookmarks\": tru");
        store.save(&Prefs::default()).unwrap();
        assert!(dir.path().join("gui.json.bak").exists());
        assert!(!dir.path().join("gui.json.tmp").exists());
    }

    #[test]
    fn bookmarks_toggle_and_stay_in_reading_order() {
        let mark = |chapter: &str, page| Bookmark {
            chapter: chapter.into(),
            page,
        };
        let mut marks = Vec::new();
        toggle_bookmark(&mut marks, mark("10", 3));
        toggle_bookmark(&mut marks, mark("2", 7));
        toggle_bookmark(&mut marks, mark("10.5", 0));
        toggle_bookmark(&mut marks, mark("10", 1));
        assert_eq!(
            marks,
            [mark("2", 7), mark("10", 1), mark("10", 3), mark("10.5", 0)]
        );
        toggle_bookmark(&mut marks, mark("10", 3));
        assert_eq!(marks, [mark("2", 7), mark("10", 1), mark("10.5", 0)]);
    }
}
