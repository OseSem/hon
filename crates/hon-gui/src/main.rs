//! hon's desktop reader: your library of manga and novels, search across every installed
//! source, and a reader for each: pictures as a long strip or page by page, and text. Progress goes to the same database
//! as the terminal app, so either one picks up where the other left off.

// Without this, Windows opens a console window next to the app. Debug builds keep it, for
// the warnings.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod backup;
mod books;
mod browse;
mod categories;
mod chrome;
mod covers;
mod downloads;
#[cfg(target_os = "macos")]
mod drawables;
mod fonts;
#[cfg(target_os = "macos")]
mod glass;
mod instance;
mod local;
mod look;
mod menus;
mod new_version;
mod novel;
mod on_disk;
mod reader;
mod reading;
mod root;
mod saved_chapters;
mod settings;
#[cfg(test)]
mod snapshots;
mod sources;
mod speech;
mod strip;
mod task;
mod theme;
mod tracking;
mod ui;
mod views;
mod watch;
mod welcome;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::AnyElement;
use hon::backup::InUse;
use hon::commands::Ctx;
use hon::commands::all_chapters;
use hon::commands::track::{Choice as LinkChoice, Tracking, note, record, take_in, with_timeout};
use hon::config::{Config, Paths, Setting, collapse_home};
use hon_core::alloc;
use hon_core::db::{
    Db, LibraryEntry, Link, NewChapter, Progress, Series, kind_of, resume_chapter, resume_page,
};
use hon_core::download::{delete_chapter, downloaded, existing_download};
use hon_core::local::{LocalSeries, LocalSource};
use hon_core::model::{
    BrowseEntry, ChapterNo, ChapterRef, Kind, MangaRef, SourceId, normalize_title,
};
use hon_core::novels::{LocalNovels, NovelSeries};
use hon_core::plugins::store::Store;
use hon_core::search::{SearchOutcome, TitleGroup, known, search_all, search_progress, title_keys};
use hon_core::sources::{Source, of_kind};
use hon_core::track::library::{first_status, missing_from_list, take_in_list};
use hon_core::track::{ANILIST, Listed, Match, Unit, local_number};
use tokio::runtime::Handle;

use crate::covers::{Cover, Covers, Trend};
use crate::novel::TextReader;
use crate::on_disk::OnDisk;
use crate::reader::{Opening, Reader};
use crate::reading::Reading;
pub use crate::root::{read_app, send, send_with};
use crate::settings::{Backdrop, Fit, Magnifier, Mode, OpenTab, Prefs, Shows, Sort, View};
use crate::task::{Task, window};
use crate::theme::source::{Choice, Loaded, Places, Source as Look, Theme as _};
use crate::theme::watch::Desktop;
use crate::ui::Picture;
use crate::ui::keyboard::{self, Key, Named};
use crate::welcome::Welcome;
use crate::welcome::gate::{self, Decision, Evidence};

/// A width and height, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

impl Size {
    pub const fn new(width: f32, height: f32) -> Size {
        Size { width, height }
    }
}

const WINDOW: Size = Size::new(1180.0, 900.0);
/// The smallest the window goes.
const MIN_WINDOW: Size = Size::new(940.0, 620.0);
const SEARCH_INPUT: &str = "search";
/// How long fetching the whole AniList list may take.
const LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// Starting hon looks for new chapters when the last look is older than this, in seconds.
const CHECK_EVERY: i64 = 60 * 60;
/// How long a restored tab reading from saved chapters waits before looking them up again.
const LOOK_UP_AFTER: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 0 } else { 2 });

/// How long after starting hon looks for new chapters. Tests run what starting does to
/// its end, so there they don't wait.
const CHECK_AFTER: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 0 } else { 3 });
/// Library series looked up at once when looking for new chapters.
const CHECKS_AT_ONCE: usize = 4;
/// New chapters the Updates screen lists.
const UPDATES_SHOWN: usize = 200;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: alloc::Alloc = alloc::Alloc;

fn main() {
    // Before anything else: an update runs the new version with this to see that it can.
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("hon-gui {}", new_version::VERSION);
        return;
    }
    #[cfg(target_os = "macos")]
    alloc::space_efficient_malloc();
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    alloc::map_big_blocks();
    abort_on_panic();
    std::thread::spawn(|| {
        reader::kept::sweep();
        new_version::sweep();
    });
    let launch = Launch::parse(std::env::args().skip(1));
    let data = Paths::detect()
        .ok()
        .and_then(|p| p.db_file.parent().map(Path::to_path_buf));
    let one_window = data
        .as_deref()
        .is_some_and(|d| settings::Store::new(d).load().one_window);
    if one_window
        && let Some(dir) = &data
        && instance::hand_over(dir, &launch)
    {
        return;
    }
    let listening = data.as_deref().filter(|_| one_window).and_then(|dir| {
        instance::listen(dir)
            .map_err(|e| eprintln!("warning: other hon-guis can't hand over to this one: {e:#}"))
            .ok()
    });
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let started = {
        let _inside = rt.enter();
        start().map_err(|e| format!("{e:#}"))
    };
    let latest = started.as_ref().ok().map(|s| s.latest.clone());
    let handle = rt.handle().clone();
    let boot_handle = handle.clone();
    gpui_platform::application().run(move |cx: &mut gpui::App| {
        if let Err(e) = theme::load_fonts(cx) {
            eprintln!("warning: hon's fonts didn't load: {e:#}");
        }
        let data = started
            .as_ref()
            .ok()
            .and_then(|s| s.settings.path().parent());
        if let Some(saved) = data.and_then(fonts::saved)
            && let Err(e) = fonts::add(saved, cx)
        {
            eprintln!("warning: the book font didn't load: {e:#}");
        }
        let (app, boot) = App::boot(started, launch, boot_handle);
        let opening = cx.open_window(window_options(cx), move |window, cx| {
            window.set_window_title("hon");
            // Building the menu bar takes AppKit 10-15 ms, which needn't hold up the window.
            window.on_next_frame(|_, cx| menus::install(cx));
            gpui::AppContext::new(cx, |cx| root::Root::new(app, boot, window, cx))
        });
        cx.spawn(async move |cx| {
            if let Err(e) = opening.await {
                eprintln!("error: hon's window didn't open: {e:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        // On a Mac gpui's quit ends the process, so `run` never returns: a quit hook is the
        // last that runs, on every platform.
        cx.on_app_quit(on_quit(latest, listening, handle.clone()))
            .detach();
        cx.on_app_quit(move |_| {
            speech::quit(&handle);
            std::future::ready(())
        })
        .detach();
        cx.activate(true);
    });
}

/// What's left to do as hon quits: send AniList what's still waiting, and remove the file
/// other hon-guis find this one by.
fn on_quit(
    latest: Option<Rc<RefCell<Rc<Ctx>>>>,
    listening: Option<instance::Listening>,
    rt: Handle,
) -> impl FnMut(&mut gpui::App) -> std::future::Ready<()> {
    let mut last = Some((latest, listening));
    move |_| {
        if let Some((latest, listening)) = last.take() {
            // Blocks rather than handing gpui a future: gpui waits 200 ms for those, and
            // AniList may take up to FINISH_TIMEOUT. iced's did the same once its window
            // was gone.
            if let Some(latest) = latest {
                let ctx = latest.borrow().clone();
                rt.block_on(ctx.finish_tracking());
            }
            drop(listening);
        }
        std::future::ready(())
    }
}

/// Puts Liquid Glass (or the older frosted view) behind the window's see-through parts, or
/// takes it out, and matches the window's own light or dark look to the palette.
fn glass(on: bool, light: bool) -> Task<Message> {
    #[cfg(target_os = "macos")]
    return window::run(move |w, _| {
        if let Err(e) = glass::apply(&*w, on, light) {
            eprintln!("warning: no glass: {e}");
        }
    });
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (on, light);
        Task::none()
    }
}

/// The window: content runs under a hidden title bar on macOS, as media apps do.
fn window_options(cx: &gpui::App) -> gpui::WindowOptions {
    let size = gpui::size(gpui::px(WINDOW.width), gpui::px(WINDOW.height));
    gpui::WindowOptions {
        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::centered(
            None, size, cx,
        ))),
        window_min_size: Some(gpui::size(
            gpui::px(MIN_WINDOW.width),
            gpui::px(MIN_WINDOW.height),
        )),
        // Elsewhere the system's title bar stays: on Windows a hidden one takes the caption
        // buttons and the window's move with it.
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("hon".into()),
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: cfg!(target_os = "macos")
                .then(|| gpui::point(gpui::px(12.), gpui::px(12.))),
        }),
        // See-through on macOS, so glass can be turned on and off while hon runs.
        window_background: if cfg!(target_os = "macos") {
            gpui::WindowBackgroundAppearance::Transparent
        } else {
            gpui::WindowBackgroundAppearance::Opaque
        },
        // Matches the desktop entry's name and StartupWMClass, so docks group the window
        // with it.
        app_id: Some("hon-gui".into()),
        ..Default::default()
    }
}

/// What hon-gui was started with, which is how other apps hand it something to read:
///
/// - `hon-gui PATH… [--page N]` reads comic files or folders, each in its own tab; a file's
///   neighbours are the other chapters. `--page` is for the first. File managers open
///   several files this way.
/// - `hon-gui TITLE` searches for TITLE.
/// - `hon-gui --read TITLE [--chapter N]` opens the series where reading left off, or at
///   chapter N, or 3:7 for chapter 7 of volume 3. `--novel` says it's a novel.
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Launch {
    query: String,
    read: bool,
    chapter: Option<String>,
    /// Files and folders, made absolute so another instance finds them too.
    paths: Vec<PathBuf>,
    /// Counted from 0; `--page` counts from 1.
    page: Option<u32>,
    /// `--welcome`: show the welcome, even when hon is set up.
    #[serde(default)]
    welcome: bool,
    #[serde(default)]
    novel: bool,
}

impl Launch {
    pub fn parse(args: impl Iterator<Item = String>) -> Launch {
        let mut launch = Launch::default();
        let mut words = Vec::new();
        let mut args = args.peekable();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--read" => launch.read = true,
                "--welcome" => launch.welcome = true,
                "--novel" => launch.novel = true,
                "--chapter" => launch.chapter = args.next(),
                "--page" => {
                    launch.page = args
                        .next()
                        .and_then(|p| p.parse::<u32>().ok())
                        .map(|p| p.saturating_sub(1));
                }
                _ => words.push(arg),
            }
        }
        // Words that all exist are paths; else a path with spaces may have come unquoted,
        // as several words. With `--read` they're a title, even when a folder of that name
        // is where hon-gui started.
        let joined = words.join(" ");
        let exists = |w: &str| Path::new(w).exists();
        let paths = if launch.read || words.is_empty() {
            Vec::new()
        } else if words.iter().all(|w| exists(w)) {
            words
        } else if exists(&joined) {
            vec![joined.clone()]
        } else {
            Vec::new()
        };
        if paths.is_empty() {
            launch.query = joined;
        }
        launch.paths = paths
            .into_iter()
            .map(PathBuf::from)
            .map(|p| std::path::absolute(&p).unwrap_or(p))
            .collect();
        launch
    }

    /// Nothing to open: hon-gui started on its own.
    pub fn is_empty(&self) -> bool {
        self.query.is_empty() && self.paths.is_empty()
    }
}

pub(crate) struct Started {
    /// Keeps a restore in another hon from running while this one is open.
    in_use: InUse,
    ctx: Rc<Ctx>,
    /// The context in use, which logging in or out of AniList swaps: sent from at exit.
    latest: Rc<RefCell<Rc<Ctx>>>,
    /// Kept outside `ctx`, which can't change, so installing a source shows up at once.
    sources: Vec<Arc<dyn Source>>,
    sources_page: sources::Page,
    covers: Covers,
    settings: settings::Store,
    paths: Paths,
    /// The config as the settings screen last saved it; `ctx.config` is as hon started.
    config: Config,
    local: Arc<LocalSource>,
    novels: Arc<LocalNovels>,
}

/// What hon's terminal app sets up (installed sources, the database, config and tracking),
/// plus the GUI's cover cache and settings next to the database. Must run inside the tokio
/// runtime: plugins and the tracking syncer start here.
fn start() -> anyhow::Result<Started> {
    start_in(Paths::detect()?)
}

/// As [`start`], with hon's files at `paths`.
fn start_in(paths: Paths) -> anyhow::Result<Started> {
    let in_use = InUse::mark_or_warn(&paths);
    let config = Config::load(&paths)?;
    let db = Db::open(&paths.db_file)?;
    let mut sources = installed_sources(&db, &paths.plugins_dir)?;
    // Always there, so library folders added in the settings read right away.
    let local = Arc::new(LocalSource::new(config.local_roots()));
    let novels = Arc::new(LocalNovels::new(config.local_roots()));
    sources.push(local.clone());
    sources.push(novels.clone());
    let tracking = Tracking::start(&paths).unwrap_or_else(|e| {
        eprintln!("warning: {e:#}");
        None
    });
    let data = paths
        .db_file
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let ctx = Rc::new(Ctx {
        sources: Vec::new(),
        db,
        config: config.clone(),
        tracking,
    });
    Ok(Started {
        in_use,
        latest: Rc::new(RefCell::new(ctx.clone())),
        ctx,
        sources,
        sources_page: sources::Page::new(paths.db_file.clone(), paths.plugins_dir.clone()),
        covers: Covers::new(data.join("covers")),
        settings: settings::Store::new(&data),
        paths,
        config,
        local,
        novels,
    })
}

/// The installed plugins. Must run inside the tokio runtime.
fn installed_sources(db: &Db, plugins_dir: &Path) -> anyhow::Result<Vec<Arc<dyn Source>>> {
    Store::new(db, plugins_dir).load_installed()
}

/// As in the terminal app: a panic ends hon, since Luau errors unwind through Rust frames
/// and hon can't build with `panic = "abort"`.
fn abort_on_panic() {
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        print(info);
        std::process::abort();
    }));
}

/// The screens the sidebar leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Library(Shelf),
    /// Chapters found since the library's series were first listed.
    Updates,
    /// Every series read, most recently first, in the library or not.
    History,
    /// Chapters downloading, waiting to, or failed.
    Downloads,
    /// Trending manga, and search results.
    Discover,
    /// The repos sources come from, and the sources to install from them.
    Sources,
    Settings,
}

/// Which library series a library screen shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelf {
    /// Everything added to the library.
    All,
    /// Library series with a chapter left partly read.
    Reading,
    /// Series in the library folders and the downloads.
    Local,
    /// Library series in the user's category with this id.
    Category(i64),
}

/// A series a library screen shows: one with progress, or one on disk not opened yet.
pub enum Item<'a> {
    Entry(&'a LibraryEntry),
    /// Added to the library and never read.
    Saved(&'a Series),
    Local(&'a LocalItem),
}

/// A series found in the library folders, with its library id once it has one.
#[derive(Debug, Clone)]
pub struct LocalItem {
    pub series: OnDisk,
    pub id: Option<i64>,
}

/// What a folder picked in the settings becomes.
#[derive(Debug, Clone, Copy)]
pub enum Folder {
    Library,
    Downloads,
}

/// A change on the settings screen.
#[derive(Debug, Clone, Copy)]
pub enum Pref {
    Mode(Mode),
    /// How novels are shown, which is the same for all of them.
    NovelMode(Mode),
    RightToLeft(bool),
    TwoPages(bool),
    Fit(Fit),
    Backdrop(Backdrop),
    Continuous(bool),
    Covers(bool),
    Sort(Sort),
    Shows(Shows),
    View(View),
    Tabs(bool),
    OneWindow(bool),
    CoverColors(bool),
    Glass(bool),
    CheckOnStart(bool),
    CheckVersion(bool),
}

#[derive(Debug, Clone)]
pub enum Message {
    Nav(Screen),
    Pref(Pref),
    /// A look picked in the settings or the welcome.
    Theme(Look),
    /// The look's files changed and were read again.
    ThemeRead(Result<Loaded, String>),
    /// The desktop's light or dark mode, or its accent, changed.
    Desktop(Desktop),
    PickScheme,
    PickedScheme(Option<PathBuf>),
    Welcome(welcome::Msg),
    WelcomeDone,
    /// For controls that only show what they'd look like, as in the welcome's preview.
    Ignore,
    /// macOS took the pixels of decoded pages: the readers make them again.
    Purged,
    /// Stops waiting to read the series shown, and shows its chapters.
    ShowChapters,
    /// Esc in the reader with nothing of its own to leave, and whether the window is full
    /// screen.
    ReaderEscape(window::Mode),
    /// The window's mode after a resize, which is how leaving full screen with the window's
    /// own button or the window manager shows.
    WindowMode(window::Mode),
    /// Goes through the welcome again, from Settings.
    RunWelcome,
    /// Adds the series to the library, or takes it out when it's in. Adding asks for its
    /// categories first, unless there are none or the setting says where new series go.
    ToggleLibrary(i64),
    Categories(categories::Msg),
    /// The library's search, as it's typed.
    LibrarySearch(String),
    UnreadOnly(bool),
    Help,
    Query(String),
    Search,
    /// What a search has found so far, before every source has answered.
    SearchedSome(u64, Arc<SearchOutcome>),
    Searched(u64, Arc<SearchOutcome>),
    ClearSearch,
    /// A search result, by index.
    OpenResult(usize),
    /// A library series by id; `read` opens the reader where reading left off.
    OpenEntry {
        id: i64,
        read: bool,
    },
    /// The search for a library series: its id, whether to read, and the outcome.
    Found(i64, bool, Result<Arc<SearchOutcome>, String>),
    /// The series' chapters from the sources it was found on before; `None` when none
    /// answered, so it's searched for instead.
    Known(i64, bool, Option<Box<TitleGroup>>),
    /// The chapters a restored tab's series had when last looked up, read from disk while
    /// the look-up runs.
    Remembered(i64, Box<TitleGroup>),
    /// Series `id` as opened from the library folders, with its files' own titles read.
    Titled(i64, Box<LocalSeries>),
    CoverLoaded(String, Box<Cover>),
    /// AniList's names for a title, by cover key; `None` when AniList couldn't be asked.
    NamesLoaded(String, Option<covers::Names>),
    /// The art behind a series' header, by cover key.
    HeaderLoaded(String, covers::Header),
    Trending(Kind, Vec<Trend>),
    /// Discover's source tabs.
    Browse(browse::Msg),
    /// Searches the sources for a title picked on Discover.
    SearchFor(String),
    /// Shows a series' whole description, or folds it again.
    More,
    /// Starts moving the window.
    Drag,
    PickSource(views::SourceChoice),
    /// A chapter (index into the series' source's chapters) and the page to start on.
    Read(usize, u32),
    Continue,
    ToggleRead(ChapterNo),
    SortChapters,
    /// Folds a volume's chapters away on the series page, or shows them.
    FoldVolume(String),
    /// Something the EPUBs of the series with this id say.
    InBooks(i64, books::Found),
    /// An EPUB hon was asked to open, and the series it's in.
    OpenEpub(PathBuf, Result<Option<Box<NovelSeries>>, String>),
    /// Asks where to write the novel shown as one EPUB: all of it, or the chapters
    /// downloaded.
    Export(views::Batch),
    ExportTo(i64, views::Batch, Option<PathBuf>),
    Exported(ExportStep),
    StopExport,
    /// Downloads Literata, for novels.
    GetFont,
    GotFont(Result<fonts::Fonts, String>),
    /// gpui has it now.
    FontAdded,
    /// Reads novels in a font that's there already.
    SystemFont,
    Back,
    /// The mouse's back button: what Esc does.
    MouseBack,
    /// The mouse's forward button: goes again where Back left.
    Forward,
    /// A message for the reader in the tab with this id.
    Reader(u64, reader::Msg),
    /// The same, for a novel's.
    Text(u64, novel::Msg),
    /// Shows a tab by its index; `None` shows the library screens.
    SelectTab(Option<usize>),
    CloseTab(usize),
    Sources(sources::Msg),
    Key(keyboard::Event),
    Resized(Size),
    Scale(f32),
    Dismiss,
    /// A series in the library folders, by its folder or file.
    OpenLocal(PathBuf),
    /// A comic file or folder from outside, dropped on the window; and the page to open at.
    OpenPath(PathBuf, Option<u32>),
    /// Another `hon-gui` started, and handed its arguments over to this one.
    Launched(Launch),
    Rescan,
    Scanned(Vec<OnDisk>),
    Watch(watch::Change),
    /// Changes `config.toml`.
    Config(Setting),
    PickFolder(Folder),
    Picked(Folder, Option<PathBuf>),
    RemoveFolder(usize),
    SettingsPane(views::Pane),
    /// The viewer command, as it's typed.
    ViewerDraft(String),
    Tracking(tracking::Msg),
    Backup(backup::Msg),
    /// AniList's matches for a series opened before it was linked, by series id.
    LinkMatches(i64, Result<Vec<Match>, String>),
    /// The AniList entry picked for a series, or not tracking it.
    Link(i64, LinkChoice),
    /// Closes the question of which entry a series is, until it's opened again.
    LinkLater(i64),
    /// Asks again which AniList entry a series is, to change it.
    ChangeLink(i64),
    /// A match's poster: series id, entry id, and the image when it came.
    Poster(i64, i64, Option<Picture>),
    /// The AniList list, to take into the library.
    Listed(Result<Vec<Listed>, String>),
    /// How many library series went on the AniList list.
    ListSent(Result<usize, String>),
    /// A series added to the AniList list on its own.
    Sent(Result<(), String>),
    /// AniList's number for a series opened (series id, entry id), or the note to show
    /// when it couldn't be asked and that's worth saying.
    Pulled(i64, i64, Result<u32, Option<String>>),
    Download(downloads::Msg),
    /// Downloads chapter `index` of the series shown.
    DownloadChapter(usize),
    /// Downloads several chapters of the series shown.
    DownloadMany(views::Batch),
    /// Downloads the new chapter at this index of the updates.
    DownloadNew(usize),
    /// Deletes the download of a chapter of the series shown.
    DeleteDownload(ChapterNo),
    /// Opens a series' reader at a chapter.
    ReadChapter(i64, ChapterNo),
    /// Looks for new chapters of every library series.
    CheckUpdates,
    /// A library series as its sources list it now.
    Checked(i64, Box<Looked>),
    /// A newer hon-gui: looking for one, and installing it.
    NewVersion(new_version::Msg),
}

impl Message {
    /// Goes somewhere, which forgets where Forward would go.
    fn navigates(&self) -> bool {
        matches!(
            self,
            Message::Nav(_)
                | Message::OpenResult(_)
                | Message::OpenEntry { .. }
                | Message::OpenLocal(_)
                | Message::OpenPath(..)
                | Message::Launched(_)
                | Message::SearchFor(_)
                | Message::Browse(browse::Msg::Open(_))
                | Message::Read(..)
                | Message::Continue
                | Message::SelectTab(_)
                | Message::CloseTab(_)
        )
    }
}

pub struct App {
    rt: Handle,
    ctx: Result<Rc<Ctx>, String>,
    /// Shared with `main`, which sends queued progress from it at exit.
    latest: Option<Rc<RefCell<Rc<Ctx>>>>,
    in_use: Option<InUse>,
    backup: backup::Page,
    tracking: tracking::Page,
    /// Series whose AniList question got "Not now": not asked again until hon restarts.
    not_now: HashSet<i64>,
    /// The installed sources. `ctx.sources` stays empty in the GUI.
    pub sources: Vec<Arc<dyn Source>>,
    sources_page: Option<sources::Page>,
    paths: Option<Paths>,
    config: Option<Config>,
    local: Option<Arc<LocalSource>>,
    novels: Option<Arc<LocalNovels>>,
    /// The library folders' series, by title.
    shelf_local: Vec<LocalItem>,
    /// Folders the watcher can't watch, said once each.
    unwatched: HashSet<String>,
    /// Cover keys looked for in the library folders.
    local_covers: HashSet<String>,
    viewer_draft: String,
    covers: Option<Covers>,
    /// AniList's names by cover key; `None` while asked, or when asking failed.
    names: HashMap<String, Option<covers::Names>>,
    /// Covers by key; `None` while one is being fetched.
    cover_cache: HashMap<String, Option<Cover>>,
    settings_store: Option<settings::Store>,
    prefs: Prefs,
    /// Where themes are looked for; `None` when hon's paths couldn't be found.
    places: Option<Places>,
    /// The looks to pick from, each as it reads now.
    themes: Vec<Choice>,
    /// What the look in use came from, or why it couldn't be read.
    theme_status: Result<String, String>,
    desktop: Desktop,
    /// Showing the welcome, at this step.
    welcome: Option<Welcome>,
    screen: Screen,
    settings_pane: views::Pane,
    /// Showing the keyboard shortcuts.
    help: bool,
    /// Where Back left, the latest last, for Forward. Going anywhere else forgets it.
    ahead: Vec<Ahead>,
    /// The series page lists unread chapters only.
    unread_only: bool,
    /// Every series read, most recently first, in the library or not.
    library: Vec<LibraryEntry>,
    /// The series added to the library, most recently first.
    saved: Vec<Series>,
    pub categories: categories::State,
    library_search: String,
    query: String,
    searching: bool,
    generation: u64,
    outcome: Option<Arc<SearchOutcome>>,
    /// The search and series of a result opened before every source answered, which takes
    /// in the sources that answer after.
    opened_early: Option<(u64, i64)>,
    /// Open series, each with its reader when reading. Without tabs there's one at most.
    tabs: Vec<Tab>,
    /// The tab shown; `None` shows the library screens.
    active: Option<usize>,
    /// The id the next tab gets.
    next_tab: u64,
    /// What `shown_reader` was after the last message.
    reader_on_screen: Option<(u64, bool)>,
    window: Size,
    /// Device pixels per logical pixel on the window's display, which pages are decoded for.
    scale: f32,
    notes: Vec<String>,
    trending: Vec<Trend>,
    trending_novels: Vec<Trend>,
    browse: browse::Browse,
    /// Keys whose header art was asked for.
    banners: HashSet<String>,
    /// Open the first result of the next search and resume reading it.
    read_first: bool,
    /// The chapter `read_first` opens, instead of where reading left off.
    read_at: Option<ChapterNo>,
    newest_first: bool,
    /// The same for novels, whose volumes read from the first.
    novels_newest_first: bool,
    /// What novels' files say, by series id.
    facts: HashMap<i64, books::Facts>,
    pub exporting: Option<Exporting>,
    /// Literata is on its way.
    pub getting_font: bool,
    pub downloads: downloads::Queue,
    /// Unread chapters of each series the sources have listed, by series id.
    pub unread: HashMap<i64, u32>,
    /// The latest new chapters, and whether each is downloaded.
    pub updates: Vec<(NewChapter, bool)>,
    /// Looking for new chapters, this far.
    pub checking: Option<Checking>,
    /// New chapters found since the Updates screen was last shown.
    pub unseen: usize,
    pub new_version: new_version::State,
}

/// A novel being written as one EPUB.
pub struct Exporting {
    pub series: i64,
    pub done: usize,
    pub total: usize,
    dest: PathBuf,
    /// Stops it when dropped.
    _task: task::AbortOnDrop,
}

#[derive(Debug, Clone)]
pub enum ExportStep {
    /// This many chapters are in it.
    At(usize),
    Done(Result<(), String>),
}

/// What looking a library series up for new chapters found.
#[derive(Debug, Clone)]
pub enum Looked {
    /// From the sources it was found on before.
    Known(Option<TitleGroup>),
    /// By searching every source, for a series not found on any yet.
    Searched(Arc<SearchOutcome>),
}

/// How far a look for new chapters is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checking {
    pub done: usize,
    pub total: usize,
    /// New chapters found so far.
    pub found: usize,
}

/// A place Back left, and what Forward needs to go there again.
enum Ahead {
    Screen(Screen),
    /// A series page, as it was.
    Series(Box<SeriesView>),
    /// The reader of the series with this id, closed in this chapter.
    Reader(i64, ChapterNo),
}

/// An open series, and its reader while reading.
pub struct Tab {
    /// Stays the same while the tab is open, so a reader's late messages find their tab.
    pub id: u64,
    pub series: SeriesView,
    pub reader: Option<Reading>,
    /// The description is unfolded.
    pub more: bool,
    /// Was reading when hon last closed; the reader opens again when the tab is shown.
    resume: bool,
    /// The chapter to read once the chapters are known, instead of where reading left off.
    open_at: Option<ChapterNo>,
    /// Asked to read, and waiting for the sources to say which chapters there are: shows
    /// the reader coming instead of the chapter list it would flash past.
    pub opening: bool,
}

impl Tab {
    /// Reading, or about to: what the tab strip shows. A series page opened only to look at
    /// its chapters isn't a tab.
    pub fn reading(&self) -> bool {
        self.reader.is_some() || self.resume || self.opening
    }
}

pub struct SeriesView {
    pub series: Series,
    /// `None` while the series is being looked up on the sources.
    pub group: Option<TitleGroup>,
    pub failed: Option<String>,
    pub source: Option<SourceId>,
    /// The source it was opened on from its list, chosen over the one last read on.
    opened_on: Option<SourceId>,
    pub progress: HashMap<ChapterNo, Progress>,
    /// Downloaded chapters and their files.
    pub downloads: Vec<(ChapterNo, PathBuf)>,
    /// The chosen source's chapters and the downloaded ones, ascending.
    chapters: Vec<ChapterRef>,
    /// Asking which AniList entry the series is: the first time it's opened, or to change
    /// it.
    pub linking: Option<tracking::Picking>,
    /// Its AniList entry, or that it isn't tracked; `None` while not picked, or logged out.
    pub link: Option<Link>,
    /// Volumes folded or shown by hand; else the one being read is shown.
    pub folds: HashMap<String, bool>,
}

impl SeriesView {
    fn new(
        series: Series,
        progress: HashMap<ChapterNo, Progress>,
        downloads: Vec<(ChapterNo, PathBuf)>,
    ) -> SeriesView {
        let mut view = SeriesView {
            series,
            group: None,
            failed: None,
            source: None,
            opened_on: None,
            progress,
            downloads,
            chapters: Vec::new(),
            linking: None,
            link: None,
            folds: HashMap::new(),
        };
        view.rebuild();
        view
    }

    /// The chosen source's chapters and the downloaded ones, ascending.
    pub fn chapters(&self) -> &[ChapterRef] {
        &self.chapters
    }

    fn set_group(&mut self, group: TitleGroup) {
        let opened_on = self.opened_on.clone().filter(|s| group.source(s).is_some());
        let source = opened_on.unwrap_or_else(|| starting_source(&group, &self.progress));
        self.source = Some(source);
        self.group = Some(group);
        self.failed = None;
        self.rebuild();
    }

    /// Shows the series on `source`, now or once it answers.
    fn open_on(&mut self, source: SourceId) {
        if self
            .group
            .as_ref()
            .is_some_and(|g| g.source(&source).is_some())
        {
            self.set_source(source.clone());
        }
        self.opened_on = Some(source);
    }

    /// Takes in the chapter titles read from `series`' files since it was opened.
    fn take_titles(&mut self, series: &LocalSeries) {
        let manga = series.manga();
        let sources = self.group.iter_mut().flat_map(|g| &mut g.sources);
        for source in sources.filter(|s| s.manga.source == manga.source && s.manga.id == manga.id) {
            source.chapters = series.chapter_refs();
        }
        self.rebuild();
    }

    fn set_source(&mut self, source: SourceId) {
        self.source = Some(source);
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let mut chapters = match (&self.group, &self.source) {
            (Some(group), Some(source)) => group
                .source(source)
                .map(|s| s.chapters.clone())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        for (number, path) in &self.downloads {
            if !chapters.iter().any(|c| c.number == *number) {
                chapters.push(local::chapter(*number, path));
            }
        }
        chapters.sort_by_key(|c| c.number);
        self.chapters = chapters;
    }

    pub fn downloaded(&self, number: ChapterNo) -> bool {
        self.downloads.iter().any(|(n, _)| *n == number)
    }

    /// The source progress is saved on: the chosen one, else the downloads.
    pub fn progress_source(&self) -> SourceId {
        self.source.clone().unwrap_or_else(local::id)
    }

    /// The chapter and page reading picks up at.
    pub fn resume(&self) -> Option<(usize, u32)> {
        let numbers: Vec<ChapterNo> = self.chapters.iter().map(|c| c.number).collect();
        let n = resume_chapter(&numbers, &self.progress)?;
        let index = self.chapters.iter().position(|c| c.number == n)?;
        let progress = self.progress.get(&n);
        let novel = self.series.kind() == Kind::Novel;
        let page = match progress {
            // The reader fits a place in the text to how this source splits it.
            Some(p) if !p.read && novel => p.last_page.unwrap_or(0),
            // A downloaded chapter is the same file whichever source saved the page.
            Some(p) if !p.read && self.downloaded(n) => p.last_page.unwrap_or(0),
            _ => resume_page(progress, &self.progress_source()),
        };
        Some((index, page))
    }

    /// Whether the volume called `name` shows its chapters: the one reading is in does,
    /// and an only one.
    pub fn unfolded(&self, name: &str) -> bool {
        if let Some(&shown) = self.folds.get(name) {
            return shown;
        }
        let numbers: Vec<ChapterNo> = self.chapters.iter().map(|c| c.number).collect();
        let volume = |n: &ChapterNo| books::volume_name(*n);
        let one = numbers.first().map(volume) == numbers.last().map(volume);
        one || resume_chapter(&numbers, &self.progress)
            .or(numbers.first().copied())
            .is_some_and(|n| volume(&n) == name)
    }

    /// The page chapter `n` opens at: where it was left, unless it was read to the end.
    pub fn page_in(&self, n: ChapterNo) -> u32 {
        match self.progress.get(&n) {
            Some(p) if !p.read => p.last_page.unwrap_or(0),
            _ => 0,
        }
    }

    /// Where reading picks up when that's a downloaded chapter left partway: readable
    /// before any source answers.
    pub fn resume_downloaded(&self) -> Option<(usize, u32)> {
        let (&n, p) = self
            .progress
            .iter()
            .max_by_key(|(n, p)| (p.updated_at, **n))?;
        if p.read || !self.downloaded(n) {
            return None;
        }
        let index = self.chapters.iter().position(|c| c.number == n)?;
        Some((index, p.last_page.unwrap_or(0)))
    }

    /// The chapters an export has: the downloaded ones, or all.
    pub fn to_export(&self, which: views::Batch) -> impl Iterator<Item = &ChapterRef> {
        let all = which != views::Batch::Downloaded;
        self.chapters
            .iter()
            .filter(move |c| all || self.downloaded(c.number))
    }

    /// The chapters `batch` downloads: those not downloaded yet, from a source.
    pub fn to_download(&self, batch: views::Batch) -> Vec<ChapterRef> {
        let unread = |c: &&ChapterRef| !self.progress.get(&c.number).is_some_and(|p| p.read);
        let wanted = |c: &&ChapterRef| downloadable(c) && !self.downloaded(c.number);
        let pick = |chapters: &[ChapterRef], unread_only: bool, n: usize| -> Vec<ChapterRef> {
            chapters
                .iter()
                .filter(|c| !unread_only || unread(c))
                .filter(wanted)
                .take(n)
                .cloned()
                .collect()
        };
        match batch {
            views::Batch::Next(n) => {
                let from = self.resume().map_or(0, |(i, _)| i);
                pick(&self.chapters[from..], true, n)
            }
            views::Batch::Unread => pick(&self.chapters, true, usize::MAX),
            views::Batch::All => pick(&self.chapters, false, usize::MAX),
            // Only for exports.
            views::Batch::Downloaded => Vec::new(),
        }
    }

    pub fn read_count(&self) -> usize {
        self.chapters
            .iter()
            .filter(|c| self.progress.get(&c.number).is_some_and(|p| p.read))
            .count()
    }
}

/// The source to open a series on: the one its latest progress was saved on, if it has the
/// series, else the one with the most chapters.
fn starting_source(group: &TitleGroup, progress: &HashMap<ChapterNo, Progress>) -> SourceId {
    progress
        .values()
        .filter_map(|p| Some((p.updated_at, p.source.as_deref()?)))
        .max_by_key(|&(at, _)| at)
        .and_then(|(_, slug)| {
            group
                .sources
                .iter()
                .find(|s| s.manga.source.slug() == slug)
                .map(|s| s.manga.source.clone())
        })
        .unwrap_or_else(|| group.best_source())
}

fn open_series(db: &Db, group: TitleGroup, download_dir: &Path) -> anyhow::Result<SeriesView> {
    let series = db.series_of(group.kind, &group.keys, &group.title)?;
    let progress = db.progress(series.id)?;
    remember_sources(db, series.id, &group)?;
    let downloads = downloaded(download_dir, &series.title, series.kind());
    let mut view = SeriesView::new(series, progress, downloads);
    view.set_group(group);
    Ok(view)
}

/// Keeps where a series was found, so opening it again needn't search.
fn remember_sources(db: &Db, series: i64, group: &TitleGroup) -> anyhow::Result<()> {
    let found: Vec<MangaRef> = group.sources.iter().map(|s| s.manga.clone()).collect();
    db.set_series_sources(series, &found)
}

/// The installed sources a series was found on before, with its entry on each.
fn known_entries(
    ctx: &Ctx,
    sources: &[Arc<dyn Source>],
    series: i64,
) -> Vec<(Arc<dyn Source>, MangaRef)> {
    let entries = ctx.db.series_sources(series).unwrap_or_default();
    entries
        .into_iter()
        .filter_map(|e| {
            let source = sources.iter().find(|s| s.id().slug() == e.source)?;
            let manga = MangaRef {
                source: source.id(),
                id: e.id,
                title: e.title,
                alt_titles: Vec::new(),
                url: e.url,
            };
            Some((source.clone(), manga))
        })
        .collect()
}

/// The search result that is the library series `id`.
fn find_group(db: &Db, id: i64, outcome: &SearchOutcome) -> anyhow::Result<Option<TitleGroup>> {
    for group in outcome.groups.iter().filter(|g| g.kind == kind_of(id)) {
        if db.find_series_of(group.kind, &group.keys)? == Some(id) {
            return Ok(Some(group.clone()));
        }
    }
    Ok(None)
}

/// Remembers every chapter a series' sources list, the source with the most first.
/// Returns how many are new.
fn record_listed(db: &Db, id: i64, group: &TitleGroup) -> anyhow::Result<usize> {
    let chapters: Vec<ChapterRef> = group
        .sources
        .iter()
        .flat_map(|s| s.chapters.iter().cloned())
        .collect();
    db.record_chapters(id, &chapters)
}

/// Whether a chapter comes from a source it can be downloaded from, not from disk.
fn downloadable(ch: &ChapterRef) -> bool {
    ch.source != local::id() && !on_disk(&ch.source)
}

/// Whether a source is the library folders', not a plugin.
fn on_disk(source: &SourceId) -> bool {
    [hon_core::local::SLUG, hon_core::novels::SLUG].contains(&source.slug())
}

/// The key a cover is cached under. A novel's is apart from that of the manga made from it.
pub fn cover_key(kind: Kind, title: &str) -> String {
    let key = normalize_title(title);
    match kind {
        Kind::Manga => key,
        // Two spaces, which no title has once it's normalized.
        Kind::Novel => format!("novel  {key}"),
    }
}

impl App {
    fn boot(started: Result<Started, String>, launch: Launch, rt: Handle) -> (App, Task<Message>) {
        let mut app = App::assemble(started, &launch, rt);
        let task = app.begin(launch);
        (app, task)
    }

    /// What hon does as it opens.
    fn begin(&mut self, launch: Launch) -> Task<Message> {
        if self.welcome.is_some()
            && let (Some(page), Ok(ctx)) = (&mut self.sources_page, &self.ctx)
        {
            page.refresh(&ctx.db);
        }
        self.show_source_settings();
        self.desktop = theme::watch::desktop_now();
        let mut tasks = vec![
            self.apply_theme(),
            self.refresh_library(),
            self.load_trending(),
            self.rescan(),
        ];
        if let Ok(ctx) = self.ctx.clone() {
            tasks.push(self.restore_tabs(&ctx));
        }
        if let Ok(ctx) = self.ctx.clone() {
            tasks.push(self.sync_list(&ctx));
        }
        if let Ok(ctx) = self.ctx.clone() {
            tasks.push(self.launch(&ctx, launch));
        }
        if self.welcome.is_none() && self.check_due() {
            // After the tab being read has its first pages: the look-ups go to the same
            // sources, and run at once they held resuming up by about a tenth of a second
            // or more.
            let wait = async { tokio::time::sleep(CHECK_AFTER).await };
            tasks.push(Task::perform(wait, |()| Message::CheckUpdates));
        }
        // Not in tests, which run what starting does and mustn't ask GitHub.
        if new_version::ENABLED && !cfg!(test) && self.prefs.check_version {
            tasks.push(new_version::check(false).map(Message::NewVersion));
        }
        Task::batch(tasks)
    }

    /// An app with nothing in it, that has done nothing: to hold a place.
    #[cfg(test)]
    fn empty(rt: Handle) -> App {
        App::assemble(Err(String::new()), &Launch::default(), rt)
    }

    /// The app's state from what `start` found, before anything runs.
    fn assemble(started: Result<Started, String>, launch: &Launch, rt: Handle) -> App {
        let (ctx, in_use, latest, sources, page, covers, store, paths, config, local, novels) =
            match started {
                Ok(s) => (
                    Ok(s.ctx),
                    Some(s.in_use),
                    Some(s.latest),
                    s.sources,
                    Some(s.sources_page),
                    Some(s.covers),
                    Some(s.settings),
                    Some(s.paths),
                    Some(s.config),
                    Some(s.local),
                    Some(s.novels),
                ),
                Err(e) => (
                    Err(e),
                    None,
                    None,
                    Vec::new(),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                ),
            };
        let viewer_draft = config
            .as_ref()
            .and_then(|c| c.viewer.clone())
            .unwrap_or_default();
        let prefs = store.as_ref().map(|s| s.load()).unwrap_or_default();
        let places = paths
            .as_ref()
            .and_then(|p| p.config_file.parent())
            .map(|dir| Places::detect(dir.to_path_buf()));
        let evidence = Evidence {
            onboarded: prefs.onboarded,
            opening: !launch.is_empty(),
            asked: launch.welcome,
        };
        let decision = gate::decide(evidence, settings::WELCOME);
        let welcome = (decision == Decision::Welcome)
            .then(|| Welcome::at(welcome::Step::from_index(prefs.welcome_step)));
        App {
            rt,
            ctx,
            latest,
            in_use,
            backup: backup::Page::default(),
            tracking: tracking::Page::default(),
            not_now: HashSet::new(),
            sources,
            sources_page: page,
            paths,
            config,
            local,
            novels,
            shelf_local: Vec::new(),
            unwatched: HashSet::new(),
            local_covers: HashSet::new(),
            viewer_draft,
            covers,
            cover_cache: HashMap::new(),
            names: HashMap::new(),
            settings_store: store,
            prefs,
            places,
            themes: Vec::new(),
            theme_status: Ok(String::new()),
            desktop: Desktop::default(),
            welcome,
            screen: Screen::Home,
            settings_pane: views::Pane::default(),
            help: false,
            ahead: Vec::new(),
            unread_only: false,
            library: Vec::new(),
            saved: Vec::new(),
            categories: categories::State::default(),
            library_search: String::new(),
            query: String::new(),
            searching: false,
            generation: 0,
            outcome: None,
            opened_early: None,
            tabs: Vec::new(),
            active: None,
            next_tab: 0,
            reader_on_screen: None,
            window: WINDOW,
            scale: 2.0,
            notes: Vec::new(),
            trending: Vec::new(),
            trending_novels: Vec::new(),
            browse: browse::Browse::default(),
            banners: HashSet::new(),
            read_first: false,
            read_at: None,
            newest_first: true,
            novels_newest_first: false,
            facts: HashMap::new(),
            exporting: None,
            getting_font: false,
            downloads: downloads::Queue::default(),
            unread: HashMap::new(),
            updates: Vec::new(),
            checking: None,
            unseen: 0,
            new_version: new_version::State::default(),
        }
    }

    /// Whether the look in use is the desktop's light or dark mode and accent.
    fn uses_desktop(&self) -> bool {
        self.places
            .as_ref()
            .is_some_and(|p| self.prefs.theme.resolve(p) == Look::Desktop)
    }

    /// Reads the look chosen and draws with it; when it can't be read, hon's own colours
    /// stay and the settings say why.
    fn apply_theme(&mut self) -> Task<Message> {
        let read = match &self.places {
            Some(places) => self.prefs.theme.read(places, &self.desktop),
            None => Look::default().read(&Places::detect(PathBuf::new()), &self.desktop),
        };
        self.show_theme(read)
    }

    fn show_theme(&mut self, read: Result<Loaded, String>) -> Task<Message> {
        let palette = match read {
            Ok(loaded) => {
                self.theme_status = Ok(loaded.label);
                loaded.palette
            }
            Err(e) => {
                self.theme_status = Err(e);
                Look::default()
                    .load(&Places::detect(PathBuf::new()))
                    .map(|l| l.palette)
                    .unwrap_or(theme::Palette::DARK)
            }
        };
        theme::set(palette, self.prefs.cover_colors);
        let glass_on = cfg!(target_os = "macos") && self.prefs.glass;
        theme::set_glass(glass_on);
        self.refresh_themes();
        // A reader open keeps the series' color it opened with; give it the new one.
        for tab in &mut self.tabs {
            if let Some(reader) = tab.reader.as_mut() {
                reader.recolor();
            }
        }
        glass(glass_on, palette.light)
    }

    /// Reads every look offered again, for the cards' swatches.
    fn refresh_themes(&mut self) {
        if let Some(places) = &self.places {
            self.themes = Choice::all(places, &self.prefs.theme, &self.desktop);
        }
    }

    /// The tab whose reader scrolls by itself, which wants a tick each frame.
    fn autoscrolling(&self) -> Option<u64> {
        let tab = self.tab()?;
        tab.reader
            .as_ref()
            .is_some_and(Reading::autoscrolling)
            .then_some(tab.id)
    }

    /// The tick for the reader that scrolls by itself, if there's one.
    fn frame(&self, now: std::time::Instant) -> Option<Message> {
        let id = self.autoscrolling()?;
        Some(self.tab()?.reader.as_ref()?.frame(id, now))
    }

    fn window_size(&self) -> (f32, f32) {
        (self.window.width, self.window.height)
    }

    fn refresh_library(&mut self) -> Task<Message> {
        let Ok(ctx) = self.ctx.clone() else {
            return Task::none();
        };
        match ctx.db.library() {
            Ok(library) => self.library = library,
            Err(e) => self.notes.push(format!("{e:#}")),
        }
        match ctx.db.library_series() {
            Ok(saved) => self.saved = saved,
            Err(e) => self.notes.push(format!("{e:#}")),
        }
        match ctx.db.unread_counts() {
            Ok(unread) => self.unread = unread,
            Err(e) => self.notes.push(format!("{e:#}")),
        }
        self.refresh_categories(&ctx);
        for item in &mut self.shelf_local {
            if item.id.is_none() {
                item.id = found_id(&ctx, &item.series);
            }
        }
        self.refresh_updates();
        let wanted: Vec<Wanted> = self
            .library
            .iter()
            .map(|e| &e.series)
            .chain(&self.saved)
            .map(Wanted::of)
            .collect();
        let covers = self.want_covers(wanted);
        match self.featured() {
            Some((kind, title)) => Task::batch([covers, self.want_banner(kind, &title)]),
            None => covers,
        }
    }

    /// Drops the search results, and any search still running.
    fn clear_search(&mut self) {
        self.outcome = None;
        self.searching = false;
        self.read_first = false;
        self.generation += 1;
    }

    fn load_trending(&self) -> Task<Message> {
        let Some(covers) = self.covers.clone().filter(|_| self.prefs.covers) else {
            return Task::none();
        };
        // An old saved list isn't shown while a newer one comes: the covers it replaced would
        // stay decoded, up to the off-screen budget. It's kept for when AniList can't be
        // reached.
        Task::batch([Kind::Manga, Kind::Novel].map(|kind| {
            let covers = covers.clone();
            let job = self.rt.spawn(async move {
                let saved = covers.saved_trending(kind).await;
                if let Some((trends, true)) = saved {
                    return trends;
                }
                let trends = covers.trending(kind).await;
                match saved {
                    Some((old, _)) if trends.is_empty() => old,
                    _ => trends,
                }
            });
            Task::perform(job, move |trends| {
                Message::Trending(kind, trends.unwrap_or_default())
            })
        }))
    }

    /// Asks for the art behind a series' header, once its cover is in.
    fn want_banner(&mut self, kind: Kind, title: &str) -> Task<Message> {
        let key = cover_key(kind, title);
        let cover = self
            .cover_cache
            .get(&key)
            .and_then(Option::as_ref)
            .and_then(Cover::wants_header);
        let (Some(covers), Some(cover)) = (self.covers.clone(), cover) else {
            return Task::none();
        };
        if !self.banners.insert(key.clone()) {
            return Task::none();
        }
        let fetch = self.prefs.covers;
        let job = self.rt.spawn({
            let key = key.clone();
            async move { covers.header(&key, cover, fetch).await }
        });
        Task::perform(job, move |header| {
            Message::HeaderLoaded(key.clone(), header.unwrap_or_default())
        })
    }

    /// The series whose banner shows right now: the open one, else the one on Home's hero.
    fn featured(&self) -> Option<(Kind, String)> {
        let series = match self.series() {
            Some(view) => &view.series,
            None => &self.library.first()?.series,
        };
        Some((series.kind(), series.title.clone()))
    }

    /// Fetches the covers not asked for yet. With AniList off, only those sources gave before.
    fn want_covers(&mut self, wanted: Vec<Wanted>) -> Task<Message> {
        let (Ok(ctx), Some(covers)) = (&self.ctx, &self.covers) else {
            return Task::none();
        };
        let mut tasks = Vec::new();
        for Wanted { kind, title, id } in wanted {
            let key = cover_key(kind, &title);
            let known = self.cover_cache.get_mut(&key);
            if !self.prefs.covers {
                let kept = known.is_none().then(|| covers.kept(&key));
                if let Some(kept) = kept.filter(|c| c.image.is_some()) {
                    self.cover_cache.insert(key, Some(kept));
                }
                continue;
            }
            match known {
                Some(Some(cover)) if cover.unanswered => cover.unanswered = false,
                Some(_) => continue,
                None => {
                    self.cover_cache.insert(key.clone(), None);
                }
            }
            let anilist = id.and_then(|id| linked_anilist(ctx, id));
            let covers = covers.clone();
            let job = self.rt.spawn({
                let key = key.clone();
                async move { covers.get(&key, kind, &title, anilist).await }
            });
            tasks.push(Task::perform(job, move |cover| {
                Message::CoverLoaded(key.clone(), Box::new(cover.unwrap_or_default()))
            }));
        }
        Task::batch(tasks)
    }

    /// The cover of a series being opened, and the art behind its header.
    fn want_art(&mut self, wanted: Wanted) -> Task<Message> {
        let (kind, title) = (wanted.kind, wanted.title.clone());
        let cover = self.want_covers(vec![wanted]);
        Task::batch([cover, self.want_banner(kind, &title)])
    }

    /// AniList's names for search results, to find the ones that are one series.
    fn want_names(&mut self, wanted: &[Wanted]) -> Task<Message> {
        let (Ok(ctx), Some(covers)) = (&self.ctx, &self.covers) else {
            return Task::none();
        };
        if !self.prefs.covers {
            return Task::none();
        }
        let mut tasks = Vec::new();
        for Wanted { kind, title, id } in wanted {
            let kind = *kind;
            let key = cover_key(kind, title);
            if self.names.contains_key(&key) {
                continue;
            }
            self.names.insert(key.clone(), None);
            let anilist = id.and_then(|id| linked_anilist(ctx, id));
            let (covers, title) = (covers.clone(), title.clone());
            let job = self.rt.spawn({
                let key = key.clone();
                async move { covers.names(&key, kind, &title, anilist).await }
            });
            tasks.push(Task::perform(job, move |names| {
                Message::NamesLoaded(key.clone(), names.ok().flatten())
            }));
        }
        Task::batch(tasks)
    }

    /// Shows a search's results, asking for their covers and AniList's names for them.
    fn show_results(&mut self, ctx: &Ctx, outcome: Arc<SearchOutcome>) -> Task<Message> {
        let titles: Vec<Wanted> = outcome
            .groups
            .iter()
            .map(|g| Wanted {
                kind: g.kind,
                title: g.title.clone(),
                id: ctx.db.find_series_of(g.kind, &g.keys).ok().flatten(),
            })
            .collect();
        self.outcome = Some(outcome);
        let names = self.want_names(&titles);
        self.join_results();
        Task::batch([self.want_covers(titles), names])
    }

    /// Joins search results AniList says are one series, once its names for them are in.
    fn join_results(&mut self) {
        let Some(outcome) = &self.outcome else {
            return;
        };
        let info = |g: &TitleGroup| {
            let key = cover_key(g.kind, &g.title);
            self.names.get(&key).cloned().flatten()
        };
        if let Some(groups) = covers::join_same_series(&outcome.groups, info) {
            self.outcome = Some(Arc::new(SearchOutcome {
                groups,
                failures: outcome.failures.clone(),
            }));
        }
    }

    pub fn cover(&self, kind: Kind, title: &str) -> Option<&Cover> {
        self.cover_cache
            .get(&cover_key(kind, title))
            .and_then(Option::as_ref)
    }

    /// Takes in the reader's settings and bookmarks, which change as you read.
    fn save_settings(&mut self, tab: usize) {
        let Some(tab) = self.tabs.get(tab) else {
            return;
        };
        let id = tab.series.series.id;
        let (settings, marks) = match &tab.reader {
            Some(Reading::Pages(r)) => (Some(r.settings()), r.bookmarks()),
            Some(Reading::Text(r)) => {
                self.prefs.text = r.settings().clone();
                (None, r.bookmarks())
            }
            None => return,
        };
        let saved = self
            .prefs
            .bookmarks
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        // Strip or pages is the series' own; the rest is how every series reads.
        if let Some(mut settings) = settings {
            let mode = settings.mode;
            settings.mode = self.prefs.reader.mode;
            if settings == self.prefs.reader
                && marks == saved
                && self.prefs.series_modes.get(&id) == Some(&mode)
            {
                return;
            }
            self.prefs.reader = settings;
            self.prefs.series_modes.insert(id, mode);
        }
        if marks.is_empty() {
            self.prefs.bookmarks.remove(&id);
        } else {
            self.prefs.bookmarks.insert(id, marks.to_vec());
        }
        self.save_prefs();
    }

    /// The reader's settings for `series`: everyone's, read as strip or pages as that series
    /// was last, else as the default.
    fn reading_settings(&self, series: i64) -> settings::Settings {
        let mut settings = self.prefs.reader;
        if let Some(&mode) = self.prefs.series_modes.get(&series) {
            settings.mode = mode;
        }
        settings
    }

    pub fn bookmarks(&self, series: i64) -> &[settings::Bookmark] {
        self.prefs
            .bookmarks
            .get(&series)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn save_prefs(&mut self) {
        if let Some(store) = &self.settings_store
            && let Err(e) = store.save(&self.prefs)
        {
            self.notes.push(format!("Couldn't save settings: {e:#}"));
        }
    }

    pub fn prefs(&self) -> &Prefs {
        &self.prefs
    }

    pub fn in_library(&self, id: i64) -> bool {
        self.saved.iter().any(|s| s.id == id)
    }

    pub fn library_search(&self) -> &str {
        &self.library_search
    }

    /// Whether the library's search, and what it's set to show, let a series through.
    fn searched(&self) -> impl Fn(Kind, &str) -> bool {
        let query = self.library_search.trim().to_lowercase();
        let shows = self.prefs.shows;
        move |kind, title| {
            let shown = match shows {
                Shows::All => true,
                Shows::Manga => kind == Kind::Manga,
                Shows::Novels => kind == Kind::Novel,
            };
            shown && (query.is_empty() || title.to_lowercase().contains(&query))
        }
    }

    /// How many series each category's shelf shows, in the categories' order.
    pub fn category_counts(&self) -> Vec<usize> {
        let wanted = self.searched();
        let mut counts: HashMap<i64, usize> = HashMap::new();
        for s in self.saved.iter().filter(|s| wanted(s.kind(), &s.title)) {
            for &id in self.categories.of.get(&s.id).into_iter().flatten() {
                *counts.entry(id).or_default() += 1;
            }
        }
        let all = self.categories.all.iter();
        all.map(|c| counts.get(&c.id).copied().unwrap_or(0))
            .collect()
    }

    /// The series a shelf shows, in the chosen order and narrowed by the library's search.
    /// All, Reading and the categories hold what was added to the library; Downloaded, the
    /// library folders and downloads.
    pub fn shelf(&self, shelf: Shelf) -> Vec<Item<'_>> {
        let entry = |id: Option<i64>| {
            let id = id?;
            self.library.iter().find(|e| e.series.id == id)
        };
        let wanted = self.searched();
        if shelf == Shelf::Local {
            return self
                .shelf_local
                .iter()
                .filter(|l| wanted(l.series.kind(), l.series.title()))
                .map(|l| entry(l.id).map_or(Item::Local(l), Item::Entry))
                .collect();
        }
        let mut items: Vec<Item<'_>> = self
            .saved
            .iter()
            .filter(|s| wanted(s.kind(), &s.title))
            .filter(|s| match shelf {
                Shelf::Category(id) => {
                    let of = self.categories.of.get(&s.id);
                    of.is_some_and(|of| of.contains(&id))
                }
                _ => true,
            })
            .map(|s| entry(Some(s.id)).map_or(Item::Saved(s), Item::Entry))
            .filter(|item| match (shelf, item) {
                (Shelf::Reading, Item::Entry(e)) => {
                    !e.progress.read && e.progress.last_page.is_some()
                }
                (Shelf::Reading, _) => false,
                _ => true,
            })
            .collect();
        let title = |item: &Item<'_>| match item {
            Item::Entry(e) => e.series.title.to_lowercase(),
            Item::Saved(s) => s.title.to_lowercase(),
            Item::Local(l) => l.series.title().to_lowercase(),
        };
        match self.prefs.sort {
            // Last read first; added and never read after, most recently added first.
            Sort::Recent => items.sort_by_key(|item| match item {
                Item::Entry(e) => std::cmp::Reverse(e.progress.updated_at),
                _ => std::cmp::Reverse(i64::MIN),
            }),
            Sort::Title => items.sort_by_key(title),
            Sort::Progress => items.sort_by_key(|item| match item {
                Item::Entry(e) => std::cmp::Reverse(e.read),
                _ => std::cmp::Reverse(0),
            }),
        }
        items
    }

    pub fn local_series(&self) -> &[LocalItem] {
        &self.shelf_local
    }

    pub fn config(&self) -> Option<&Config> {
        self.config.as_ref()
    }

    pub fn viewer_draft(&self) -> &str {
        &self.viewer_draft
    }

    pub fn settings_pane(&self) -> views::Pane {
        self.settings_pane
    }

    fn welcome_step(&self) -> Option<welcome::Step> {
        self.welcome.as_ref().map(|w| w.step)
    }

    /// Whether there's a novel here to read, or a source to find one on.
    pub fn reads_novels(&self) -> bool {
        let novel = |k: Kind| k == Kind::Novel;
        self.library.iter().any(|e| novel(e.series.kind()))
            || self.saved.iter().any(|s| novel(s.kind()))
            || self.shelf_local.iter().any(|l| novel(l.series.kind()))
            || self.plugin_sources().iter().any(|s| novel(s.kind()))
    }

    /// What the source with this slug has.
    pub fn kind_of_source(&self, slug: &str) -> Kind {
        let source = self.sources.iter().find(|s| s.id().slug() == slug);
        source.map_or(Kind::Manga, |s| s.kind())
    }

    /// Installed plugin sources, leaving out the library folders.
    pub fn plugin_sources(&self) -> Vec<&Arc<dyn Source>> {
        self.sources.iter().filter(|s| !on_disk(&s.id())).collect()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        Task::batch([
            task,
            self.reader_shown(),
            self.look_in_books(),
            self.browse_shown(),
        ])
    }

    /// Reads what the files of the novel shown say, those not read yet.
    fn look_in_books(&mut self) -> Task<Message> {
        let Some(tab) = self.active.and_then(|i| self.tabs.get(i)) else {
            return Task::none();
        };
        let view = &tab.series;
        if tab.reading() || view.series.kind() != Kind::Novel {
            return Task::none();
        }
        let Some(covers) = self.covers.clone() else {
            return Task::none();
        };
        let id = view.series.id;
        let facts = self.facts.entry(id).or_default();
        let files = facts.unread_files(view.chapters(), &view.downloads);
        if files.is_empty() {
            return Task::none();
        }
        let found = books::read(covers, &view.series.title, files, &self.rt);
        Task::run(found, move |f| Message::InBooks(id, f))
    }

    pub fn facts(&self, series: i64) -> Option<&books::Facts> {
        self.facts.get(&series)
    }

    /// Reads the list picked on Discover once it's on screen, if it wasn't read yet.
    fn browse_shown(&mut self) -> Task<Message> {
        let searched = self.searching || self.outcome.is_some();
        let on_screen = self.ctx.is_ok()
            && self.welcome.is_none()
            && self.active.is_none()
            && self.screen == Screen::Discover
            && !searched;
        if !on_screen {
            return Task::none();
        }
        self.browse
            .start(&self.sources, &self.rt)
            .map(Message::Browse)
    }

    /// Opens a series from a source's list, on that source: its other sources known from
    /// before stay to pick from.
    fn open_listed(&mut self, ctx: &Ctx, entry: BrowseEntry) -> Task<Message> {
        let BrowseEntry { manga, cover } = entry;
        let mut keys: Vec<String> = title_keys(&manga).collect();
        // A title with no letters or digits has no key of its own.
        if keys.is_empty() {
            keys.push(manga.title.clone());
        }
        let kind = self.kind_of_source(manga.source.slug());
        let series = ctx.db.series_of(kind, &keys, &manga.title);
        let remembered = series.and_then(|series| {
            ctx.db
                .set_series_sources(series.id, std::slice::from_ref(&manga))?;
            Ok(series)
        });
        let series = match remembered {
            Ok(series) => series,
            Err(e) => {
                self.notes.push(format!("{e:#}"));
                return Task::none();
            }
        };
        let cover = match cover {
            Some(url) => self.want_listed_cover(ctx, &series, &manga.source, url),
            None => Task::none(),
        };
        let task = self.open_by_id(ctx, series.id, false, None);
        if let Some(i) = self.tab_of(series.id) {
            self.tabs[i].series.open_on(manga.source);
        }
        Task::batch([cover, task])
    }

    /// Fetches the cover of a series opened from a source's list: AniList's, else the one
    /// the source has at `url`, which is kept.
    fn want_listed_cover(
        &mut self,
        ctx: &Ctx,
        series: &Series,
        source: &SourceId,
        url: String,
    ) -> Task<Message> {
        let source = self.sources.iter().find(|s| s.id() == *source).cloned();
        let (Some(covers), Some(source)) = (self.covers.clone(), source) else {
            return Task::none();
        };
        let (kind, title) = (series.kind(), series.title.clone());
        let key = cover_key(kind, &title);
        if self.cover(kind, &title).is_some_and(|c| c.image.is_some()) {
            return Task::none();
        }
        self.cover_cache.insert(key.clone(), None);
        let look_up = self.prefs.covers;
        let anilist = linked_anilist(ctx, series.id);
        let job = self.rt.spawn({
            let key = key.clone();
            async move {
                let mut cover = if look_up {
                    covers.get(&key, kind, &title, anilist).await
                } else {
                    covers.kept(&key)
                };
                if cover.image.is_none()
                    && let Ok(bytes) = source.fetch_cover(&url).await
                {
                    covers.keep(&key, bytes, &mut cover).await;
                }
                cover
            }
        });
        Task::perform(job, move |cover| {
            Message::CoverLoaded(key.clone(), Box::new(cover.unwrap_or_default()))
        })
    }

    /// The reader on screen and how it's wrapped: its widgets, and the strip's scroll
    /// position with them, are new when this changes.
    fn shown_reader(&self) -> Option<(u64, bool)> {
        if self.welcome.is_some() {
            return None;
        }
        let tab = self.tab().filter(|t| t.reader.is_some())?;
        Some((tab.id, theme::glass()))
    }

    /// Scrolls a reader that's back on screen to where it was, and has the ones that
    /// aren't on screen let go of their pages.
    fn reader_shown(&mut self) -> Task<Message> {
        let shown = self.shown_reader();
        let on_screen = shown.map(|(id, _)| id);
        for tab in &mut self.tabs {
            if let Some(reader) = &mut tab.reader
                && on_screen != Some(tab.id)
            {
                reader.rest();
            }
        }
        if shown == self.reader_on_screen {
            return Task::none();
        }
        self.reader_on_screen = shown;
        let rt = self.rt.clone();
        let Some(tab) = self.tab_mut() else {
            return Task::none();
        };
        let id = tab.id;
        let reader = tab.reader.as_mut();
        reader
            .and_then(|r| r.shown_again(id, &rt))
            .unwrap_or_else(Task::none)
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        let ctx = match &self.ctx {
            Ok(ctx) => ctx.clone(),
            Err(_) => return Task::none(),
        };
        if message.navigates() {
            self.ahead.clear();
            self.categories.popup = None;
        }
        match message {
            Message::Nav(screen) => {
                self.leave();
                self.screen = screen;
                match screen {
                    Screen::Discover => task::widget::focus(SEARCH_INPUT),
                    Screen::Sources => {
                        if let Some(page) = &mut self.sources_page {
                            page.refresh(&ctx.db);
                        }
                        Task::none()
                    }
                    Screen::Updates => {
                        self.unseen = 0;
                        self.refresh_library()
                    }
                    _ => self.refresh_library(),
                }
            }
            Message::Pref(change) => {
                let reader = &mut self.prefs.reader;
                match change {
                    Pref::Mode(m) => reader.mode = m,
                    Pref::NovelMode(m) => self.prefs.text.mode = m,
                    Pref::RightToLeft(on) => reader.right_to_left = on,
                    Pref::TwoPages(on) => reader.two_pages = on,
                    Pref::Fit(f) => reader.fit = f,
                    Pref::Backdrop(b) => reader.backdrop = b,
                    Pref::Continuous(on) => reader.continuous = on,
                    Pref::Covers(on) => self.prefs.covers = on,
                    Pref::Sort(sort) => self.prefs.sort = sort,
                    Pref::Shows(shows) => self.prefs.shows = shows,
                    Pref::View(view) => self.prefs.view = view,
                    Pref::OneWindow(on) => self.prefs.one_window = on,
                    Pref::CoverColors(on) => self.prefs.cover_colors = on,
                    Pref::Glass(on) => self.prefs.glass = on,
                    Pref::CheckOnStart(on) => self.prefs.check_on_start = on,
                    Pref::CheckVersion(on) => self.prefs.check_version = on,
                    Pref::Tabs(on) => {
                        self.prefs.tabs = on;
                        // Without tabs only the one shown stays open.
                        if !on {
                            let shown = self.active.map(|i| self.tabs.swap_remove(i));
                            self.tabs = shown.into_iter().collect();
                            self.active = self.active.map(|_| 0);
                            self.save_tabs();
                        }
                    }
                }
                if let Some(w) = &mut self.welcome {
                    match change {
                        Pref::Mode(_) => w.picked_mode = true,
                        Pref::RightToLeft(_) => w.picked_order = true,
                        _ => {}
                    }
                }
                self.save_prefs();
                if matches!(change, Pref::CoverColors(_) | Pref::Glass(_)) {
                    return self.apply_theme();
                }
                if matches!(change, Pref::Covers(true)) {
                    return Task::batch([self.refresh_library(), self.load_trending()]);
                }
                if matches!(change, Pref::NovelMode(_)) {
                    return self.restyle(&ctx, None);
                }
                // Open readers read the new way too. Strip or pages stays each series' own.
                let setting = match change {
                    Pref::RightToLeft(on) => Some(reader::Setting::RightToLeft(on)),
                    Pref::TwoPages(on) => Some(reader::Setting::TwoPages(on)),
                    Pref::Fit(f) => Some(reader::Setting::Fit(f)),
                    Pref::Backdrop(b) => Some(reader::Setting::Backdrop(b)),
                    Pref::Continuous(on) => Some(reader::Setting::Continuous(on)),
                    _ => None,
                };
                let Some(setting) = setting else {
                    return Task::none();
                };
                let mut tasks = Vec::new();
                for tab in &mut self.tabs {
                    let id = tab.id;
                    if let Some(reader) = tab.reader.as_mut().and_then(Reading::pages_mut) {
                        let (task, _) = reader.update(reader::Msg::Set(setting), &ctx, &self.rt);
                        tasks.push(task.map(move |m| Message::Reader(id, m)));
                    }
                }
                Task::batch(tasks)
            }
            Message::Theme(look) => {
                self.prefs.theme = look;
                if let Some(w) = &mut self.welcome {
                    w.looked = true;
                }
                self.save_prefs();
                self.apply_theme()
            }
            Message::ThemeRead(read) => self.show_theme(read),
            Message::Desktop(desktop) => {
                if desktop == self.desktop {
                    return Task::none();
                }
                self.desktop = desktop;
                if self.uses_desktop() {
                    return self.apply_theme();
                }
                self.refresh_themes();
                Task::none()
            }
            Message::PickScheme => {
                let pick = rfd::AsyncFileDialog::new()
                    .set_title("Pick a base16 scheme")
                    .add_filter("base16 scheme", &["yaml", "yml"])
                    .pick_file();
                Task::perform(pick, |picked| {
                    Message::PickedScheme(picked.map(|f| f.path().to_path_buf()))
                })
            }
            Message::PickedScheme(None) => Task::none(),
            Message::PickedScheme(Some(path)) => self.update(Message::Theme(Look::Base16(path))),
            Message::Welcome(msg) => {
                let Some(w) = &mut self.welcome else {
                    return Task::none();
                };
                w.update(msg);
                if w.step == welcome::Step::Sources
                    && let Some(page) = &mut self.sources_page
                {
                    page.refresh(&ctx.db);
                }
                self.prefs.welcome_step = self.welcome.as_ref().map_or(0, |w| w.step.index());
                self.save_prefs();
                Task::none()
            }
            Message::WelcomeDone => {
                self.prefs.onboarded = settings::WELCOME;
                self.prefs.welcome_step = 0;
                let saved = match &self.settings_store {
                    Some(store) => store.save(&self.prefs),
                    None => Ok(()),
                };
                if let Err(e) = saved {
                    self.notes
                        .push(format!("Couldn't save that hon is set up: {e:#}"));
                    return Task::none();
                }
                self.welcome = None;
                self.screen = if self.library_folders().is_empty() {
                    Screen::Home
                } else {
                    Screen::Library(Shelf::All)
                };
                Task::none()
            }
            Message::Ignore => Task::none(),
            Message::Purged => {
                let tasks = self.tabs.iter_mut().filter_map(|tab| {
                    let id = tab.id;
                    tab.reader.as_mut()?.purged(id, &self.rt)
                });
                Task::batch(tasks.collect::<Vec<_>>())
            }
            Message::ReaderEscape(window::Mode::Fullscreen) => {
                if let Some(reader) = self.tab_mut().and_then(|t| t.reader.as_mut()) {
                    reader.set_fullscreen(false);
                }
                window::set_mode(window::Mode::Windowed)
            }
            Message::ReaderEscape(_) => {
                self.close_reader(&ctx);
                Task::none()
            }
            Message::RunWelcome => {
                self.help = false;
                self.welcome = Some(Welcome::at(welcome::Step::Hello));
                Task::none()
            }
            Message::ShowChapters => {
                if let Some(tab) = self.tab_mut() {
                    tab.opening = false;
                    tab.resume = false;
                }
                Task::none()
            }
            Message::ToggleLibrary(id) => {
                let changed = if self.in_library(id) {
                    ctx.db.remove_from_library(id).map(|()| true)
                } else {
                    ctx.db.add_as_new(id)
                };
                match changed {
                    Ok(true) => {}
                    Ok(false) => return self.ask_categories(&ctx, id),
                    Err(e) => self.notes.push(format!("{e:#}")),
                }
                let library = self.refresh_library();
                Task::batch([library, self.send_to_list(&ctx, id)])
            }
            Message::Categories(msg) => self.change_categories(&ctx, msg),
            Message::LibrarySearch(query) => {
                self.library_search = query;
                Task::none()
            }
            Message::UnreadOnly(on) => {
                self.unread_only = on;
                Task::none()
            }
            Message::Help => {
                self.help = !self.help;
                Task::none()
            }
            Message::Query(q) => {
                self.query = q;
                // Erasing the search goes back to what Discover shows without one.
                if self.query.trim().is_empty() {
                    self.clear_search();
                }
                Task::none()
            }
            Message::Search => {
                // A search of your own doesn't read its first result; `launch` sets these
                // again after asking for its search.
                self.read_first = false;
                self.read_at = None;
                let query = self.query.trim().to_string();
                if query.is_empty() {
                    self.clear_search();
                    self.leave();
                    self.screen = Screen::Discover;
                    return Task::none();
                }
                self.generation += 1;
                self.searching = true;
                self.leave();
                self.screen = Screen::Discover;
                let generation = self.generation;
                let sources = self.sources.clone();
                let (tx, rx) = futures::channel::mpsc::unbounded();
                let found = tx.clone();
                let job = self.rt.spawn(async move {
                    search_progress(&sources, &query, |o| {
                        let _ =
                            found.unbounded_send(Message::SearchedSome(generation, Arc::new(o)));
                    })
                    .await
                });
                self.rt.spawn(async move {
                    let outcome = job.await.unwrap_or_else(|e| SearchOutcome {
                        groups: Vec::new(),
                        failures: vec![(SourceId::new("hon", "hon"), e.to_string())],
                    });
                    let _ = tx.unbounded_send(Message::Searched(generation, Arc::new(outcome)));
                });
                Task::run(rx, |m| m)
            }
            Message::SearchedSome(generation, outcome) => {
                if generation != self.generation {
                    return Task::none();
                }
                self.show_results(&ctx, outcome)
            }
            Message::Searched(generation, outcome) => {
                if generation != self.generation {
                    return Task::none();
                }
                self.searching = false;
                let mut covers = self.show_results(&ctx, outcome);
                if let Some((asked, id)) = self.opened_early.take()
                    && asked == generation
                    && let Some(outcome) = self.outcome.clone()
                    && matches!(find_group(&ctx.db, id, &outcome), Ok(Some(_)))
                {
                    let rest = self.update(Message::Found(id, false, Ok(outcome)));
                    covers = Task::batch([covers, rest]);
                }
                if !std::mem::take(&mut self.read_first) {
                    return covers;
                }
                if self.outcome.as_ref().is_none_or(|o| o.groups.is_empty()) {
                    self.read_at = None;
                    self.notes
                        .push(format!("Nothing found for \"{}\".", self.query.trim()));
                    return covers;
                }
                let _ = self.update(Message::OpenResult(0));
                let at = self.read_at.take();
                if let Some(tab) = self.tab_mut() {
                    tab.open_at = at;
                }
                Task::batch([covers, self.update(Message::Continue)])
            }
            Message::ClearSearch => {
                self.query.clear();
                self.clear_search();
                Task::none()
            }
            Message::OpenResult(i) => {
                let Some(group) = self.outcome.as_ref().and_then(|o| o.groups.get(i)).cloned()
                else {
                    return Task::none();
                };
                match open_series(&ctx.db, group, &self.download_dir()) {
                    Ok(view) => {
                        let wanted = Wanted::of(&view.series);
                        let id = view.series.id;
                        self.show(view);
                        if self.searching {
                            self.opened_early = Some((self.generation, id));
                        }
                        return self.want_art(wanted);
                    }
                    Err(e) => self.notes.push(format!("{e:#}")),
                }
                Task::none()
            }
            Message::OpenEntry { id, read } => self.open_by_id(&ctx, id, read, None),
            Message::Browse(browse::Msg::Open(entry)) => self.open_listed(&ctx, *entry),
            Message::Browse(msg) => {
                let (task, wanted) = self.browse.update(msg, &self.sources, &self.rt);
                let wanted = wanted
                    .into_iter()
                    .map(|m| (self.kind_of_source(m.source.slug()), m))
                    .filter(|(kind, m)| !self.cover_cache.contains_key(&cover_key(*kind, &m.title)))
                    .map(|(kind, m)| {
                        let keys: Vec<String> = title_keys(&m).collect();
                        Wanted {
                            kind,
                            title: m.title,
                            id: ctx.db.find_series_of(kind, &keys).ok().flatten(),
                        }
                    })
                    .collect();
                let covers = self.want_covers(wanted);
                Task::batch([task.map(Message::Browse), covers])
            }
            Message::OpenPath(path, page) => self.open_path(&ctx, &path, page),
            Message::Launched(launch) => {
                let focus = window::gain_focus();
                Task::batch([focus, self.launch(&ctx, launch)])
            }
            Message::Known(id, read, group) => {
                let Some(i) = self.tab_of(id) else {
                    return Task::none();
                };
                let view = &mut self.tabs[i].series;
                match group {
                    Some(group) => {
                        if let Err(e) = record_listed(&ctx.db, id, &group) {
                            self.notes.push(format!("{e:#}"));
                        }
                        self.save_chapters(id, &group);
                        self.tabs[i].series.set_group(*group);
                        self.take_more_chapters(i);
                        let pull = self.pull(&ctx, i);
                        // `opening` is cleared when Show chapters or Esc cancels the read.
                        if (read && self.tabs[i].opening) || self.resumes(i) {
                            return Task::batch([pull, self.continue_in(i)]);
                        }
                        pull
                    }
                    None => {
                        let title = view.series.title.clone();
                        self.search_series(id, read, title)
                    }
                }
            }
            Message::Found(id, read, outcome) => {
                let Some(i) = self.tab_of(id) else {
                    return Task::none();
                };
                let view = &mut self.tabs[i].series;
                let found = outcome.and_then(|outcome| match find_group(&ctx.db, id, &outcome) {
                    Ok(Some(group)) => Ok(group),
                    Ok(None) => Err(not_found(&view.series.title, &outcome)),
                    Err(e) => Err(format!("{e:#}")),
                });
                match found {
                    Ok(group) => {
                        let remembered = remember_sources(&ctx.db, id, &group)
                            .and_then(|()| record_listed(&ctx.db, id, &group));
                        if let Err(e) = remembered {
                            self.notes.push(format!("{e:#}"));
                        }
                        self.save_chapters(id, &group);
                        self.tabs[i].series.set_group(group);
                        self.take_more_chapters(i);
                        let pull = self.pull(&ctx, i);
                        // `opening` is cleared when Show chapters or Esc cancels the read.
                        if (read && self.tabs[i].opening) || self.resumes(i) {
                            return Task::batch([pull, self.continue_in(i)]);
                        }
                        pull
                    }
                    // It was opened from its file while this looked for it.
                    Err(_) if view.group.is_some() => Task::none(),
                    Err(e) => {
                        view.failed = Some(e);
                        self.tabs[i].opening = false;
                        Task::none()
                    }
                }
            }
            Message::Remembered(id, group) => {
                let Some(i) = self.tab_of(id) else {
                    return Task::none();
                };
                // The look-up got there first.
                if self.tabs[i].series.group.is_some() {
                    return Task::none();
                }
                self.tabs[i].series.set_group(*group);
                if self.resumes(i) {
                    return self.continue_in(i);
                }
                Task::none()
            }
            Message::Titled(id, series) => {
                if let Some(i) = self.tab_of(id) {
                    self.tabs[i].series.take_titles(&series);
                }
                Task::none()
            }
            Message::CoverLoaded(key, cover) => {
                let found = cover.image.is_some();
                let empty = !found && cover.info == covers::Info::default();
                let showing = self.cover_cache.get_mut(&key).and_then(Option::as_mut);
                match showing.filter(|c| c.image.is_some()) {
                    Some(c) if !found || (c.own && !cover.own) => {}
                    Some(c) if cover.unanswered => c.unanswered = true,
                    // A network error looks like this too: ask again next time it's wanted.
                    None if empty => {
                        self.cover_cache.remove(&key);
                    }
                    _ => {
                        // Its header is made from the cover now in.
                        self.banners.remove(&key);
                        self.cover_cache.insert(key, Some(*cover));
                    }
                }
                // A series on disk that AniList had no cover for has its own.
                let local = if found {
                    Task::none()
                } else {
                    self.want_local_covers()
                };
                match self.featured() {
                    Some((kind, title)) => Task::batch([local, self.want_banner(kind, &title)]),
                    None => local,
                }
            }
            Message::NamesLoaded(key, names) => {
                // None may be an error: the next search asks again.
                if names.is_none() {
                    self.names.remove(&key);
                    return Task::none();
                }
                self.names.insert(key, names);
                self.join_results();
                Task::none()
            }
            Message::HeaderLoaded(key, header) => {
                if let Some(Some(cover)) = self.cover_cache.get_mut(&key) {
                    cover.banner = header.banner;
                    cover.backdrop = header.backdrop;
                }
                Task::none()
            }
            Message::Trending(kind, trends) => {
                let wanted = trends.iter().map(|t| Wanted {
                    kind,
                    title: t.title.clone(),
                    id: None,
                });
                let wanted = wanted.collect();
                match kind {
                    Kind::Manga => self.trending = trends,
                    Kind::Novel => self.trending_novels = trends,
                }
                self.want_covers(wanted)
            }
            Message::SearchFor(title) => {
                self.query = title;
                self.update(Message::Search)
            }
            Message::More => {
                if let Some(tab) = self.tab_mut() {
                    tab.more = !tab.more;
                }
                Task::none()
            }
            Message::Drag => window::drag(),
            Message::PickSource(views::SourceChoice(id)) => {
                if let Some(tab) = self.tab_mut() {
                    tab.series.set_source(id);
                }
                Task::none()
            }
            Message::Continue => match self.active {
                Some(i) => {
                    let read = self.continue_in(i);
                    Task::batch([read, self.ask_first(&ctx, i)])
                }
                None => Task::none(),
            },
            Message::Read(index, page) => match self.active {
                Some(i) => {
                    let read = self.open_reader(index, page);
                    Task::batch([read, self.ask_first(&ctx, i)])
                }
                None => Task::none(),
            },
            Message::ToggleRead(n) => {
                let Some(view) = self.tab_mut().map(|t| &mut t.series) else {
                    return Task::none();
                };
                let read = !view.progress.get(&n).is_some_and(|p| p.read);
                let result = ctx.db.set_read(view.series.id, n, read).and_then(|()| {
                    if read {
                        ctx.tracked_read(view.series.id)?;
                    }
                    ctx.db.progress(view.series.id)
                });
                match result {
                    Ok(progress) => view.progress = progress,
                    Err(e) => self.notes.push(format!("{e:#}")),
                }
                Task::none()
            }
            Message::Download(msg) => self.on_download(msg),
            Message::DownloadChapter(i) => {
                if let Some(view) = self.series()
                    && let Some(ch) = view.chapters().get(i).cloned()
                {
                    let (id, title) = (view.series.id, view.series.title.clone());
                    self.downloads.push(id, &title, ch);
                }
                self.start_download()
            }
            Message::DownloadMany(batch) => {
                if let Some(view) = self.series() {
                    let (id, title) = (view.series.id, view.series.title.clone());
                    for ch in view.to_download(batch) {
                        self.downloads.push(id, &title, ch);
                    }
                }
                self.start_download()
            }
            Message::DownloadNew(i) => {
                let Some((new, _)) = self.updates.get(i) else {
                    return Task::none();
                };
                let source = self
                    .plugin_sources()
                    .into_iter()
                    .find(|s| s.id().slug() == new.source)
                    .map(|s| s.id());
                let Some(source) = source else {
                    let note = format!("{} isn't installed any more", new.source);
                    self.notes.push(note);
                    return Task::none();
                };
                let chapter = ChapterRef {
                    source,
                    id: new.source_chapter.clone(),
                    number: new.chapter,
                    title: new.title.clone(),
                    published: None,
                };
                let (id, title) = (new.series.id, new.series.title.clone());
                self.downloads.push(id, &title, chapter);
                self.start_download()
            }
            Message::DeleteDownload(n) => {
                let dir = self.download_dir();
                let Some(i) = self.active else {
                    return Task::none();
                };
                let view = &mut self.tabs[i].series;
                if let Some((_, path)) = view.downloads.iter().find(|(m, _)| *m == n)
                    && let Err(e) = delete_chapter(path)
                {
                    self.notes.push(format!("{e:#}"));
                }
                view.downloads = downloaded(&dir, &view.series.title, view.series.kind());
                view.rebuild();
                self.refresh_updates();
                Task::none()
            }
            Message::ReadChapter(id, n) => self.open_by_id(&ctx, id, true, Some(n)),
            Message::CheckUpdates => self.check_updates(),
            Message::Checked(id, looked) => {
                let group = match *looked {
                    Looked::Known(group) => group,
                    Looked::Searched(outcome) => match find_group(&ctx.db, id, &outcome) {
                        Ok(group) => group,
                        Err(e) => {
                            self.notes.push(format!("{e:#}"));
                            None
                        }
                    },
                };
                let found = group.map_or(Ok(0), |group| {
                    remember_sources(&ctx.db, id, &group)
                        .and_then(|()| record_listed(&ctx.db, id, &group))
                });
                let found = found.unwrap_or_else(|e| {
                    self.notes.push(format!("{e:#}"));
                    0
                });
                if self.screen != Screen::Updates || self.series().is_some() {
                    self.unseen += found;
                }
                let Some(checking) = &mut self.checking else {
                    return Task::none();
                };
                checking.done += 1;
                checking.found += found;
                // Counted over every chapter, which takes milliseconds in a big library: only
                // when there's something new. The refresh at the end counts once more.
                if found > 0
                    && let Ok(unread) = ctx.db.unread_counts()
                {
                    self.unread = unread;
                }
                if checking.done < checking.total {
                    return Task::none();
                }
                self.checking = None;
                self.prefs.checked_at = Some(hon_core::db::now());
                self.save_prefs();
                self.refresh_library()
            }
            Message::NewVersion(msg) => {
                let waits_for = self.restart_waits_for();
                self.new_version
                    .update(msg, waits_for, &mut self.notes)
                    .map(Message::NewVersion)
            }
            Message::SortChapters => {
                let order = match self.series().map(|v| v.series.kind()) {
                    Some(Kind::Novel) => &mut self.novels_newest_first,
                    _ => &mut self.newest_first,
                };
                *order = !*order;
                Task::none()
            }
            Message::FoldVolume(name) => {
                if let Some(view) = self.tab_mut().map(|t| &mut t.series) {
                    let shown = view.unfolded(&name);
                    view.folds.insert(name, !shown);
                }
                Task::none()
            }
            Message::InBooks(id, found) => {
                self.facts.entry(id).or_default().take(found);
                Task::none()
            }
            Message::OpenEpub(path, found) => self.open_epub(&ctx, &path, found),
            Message::Export(which) => self.ask_export(which),
            Message::ExportTo(_, _, None) => Task::none(),
            Message::ExportTo(id, which, Some(dest)) => self.export(id, which, dest),
            Message::Exported(ExportStep::At(done)) => {
                if let Some(e) = &mut self.exporting {
                    e.done = done;
                }
                Task::none()
            }
            Message::Exported(ExportStep::Done(result)) => {
                let Some(e) = self.exporting.take() else {
                    return Task::none();
                };
                self.notes.push(match result {
                    Ok(()) => format!("Exported to {}", e.dest.display()),
                    Err(e) => format!("The export failed: {e}"),
                });
                Task::none()
            }
            Message::StopExport => {
                self.exporting = None;
                Task::none()
            }
            Message::GetFont => {
                let data = self.data_dir().map(std::path::Path::to_path_buf);
                let Some(data) = data.filter(|_| !self.getting_font) else {
                    return Task::none();
                };
                self.getting_font = true;
                let http = hon_core::sources::http_client();
                let job = self.rt.spawn(fonts::download(http, data));
                Task::perform(job, |got| {
                    let got = got.map_err(anyhow::Error::from).flatten();
                    Message::GotFont(got.map_err(|e| format!("{e:#}")))
                })
            }
            Message::GotFont(Ok(fonts)) => Task::op(
                task::Op::Run(Box::new(move |_, cx| {
                    if let Err(e) = fonts::add(fonts, cx) {
                        eprintln!("warning: the book font didn't load: {e:#}");
                    }
                })),
                |_| Some(Message::FontAdded),
            ),
            Message::GotFont(Err(e)) => {
                self.getting_font = false;
                self.notes
                    .push(format!("{} didn't download: {e}", fonts::FAMILY));
                Task::none()
            }
            Message::FontAdded => {
                self.getting_font = false;
                self.prefs.asked_font = true;
                self.prefs.text.font = fonts::FAMILY.into();
                self.save_prefs();
                self.restyle(&ctx, None)
            }
            Message::SystemFont => {
                self.prefs.asked_font = true;
                self.save_prefs();
                Task::none()
            }
            Message::Back => self.back(),
            Message::MouseBack => self.mouse_back(),
            Message::Forward => self.forward(&ctx),
            // The reader's back arrow closes it, full screen or not.
            Message::Reader(_, reader::Msg::Close) | Message::Text(_, novel::Msg::Close) => {
                let full = self
                    .tab()
                    .and_then(|t| t.reader.as_ref())
                    .is_some_and(|r| r.fullscreen());
                self.close_reader(&ctx);
                if !full {
                    return Task::none();
                }
                window::set_mode(window::Mode::Windowed)
            }
            Message::Reader(_, reader::Msg::Drag) => self.update(Message::Drag),
            Message::Reader(id, msg) => {
                let Some(i) = self.tabs.iter().position(|t| t.id == id) else {
                    return Task::none();
                };
                let reader = self.tabs[i].reader.as_mut();
                let Some(reader) = reader.and_then(Reading::pages_mut) else {
                    return Task::none();
                };
                let before = (reader.settings(), reader.bookmarks().to_vec());
                let (task, note) = reader.update(msg, &ctx, &self.rt);
                let changed = (reader.settings(), reader.bookmarks().to_vec()) != before;
                self.notes.extend(note);
                // Only what this reader changed: its copy of the settings is from when it
                // opened, and would undo what was set on the Settings screen since.
                if changed {
                    self.save_settings(i);
                }
                task.map(move |m| Message::Reader(id, m))
            }
            Message::Text(id, msg) => self.read_text(&ctx, id, msg),
            Message::SelectTab(to) => self.select_tab(to),
            Message::CloseTab(i) => self.close_tab(i),
            Message::Sources(msg) => {
                let Some(page) = &mut self.sources_page else {
                    return Task::none();
                };
                let (task, changed) = page.update(msg, &ctx.db, &self.rt);
                match changed {
                    sources::Changed::Nothing => {}
                    sources::Changed::Installed => self.reload_sources(&ctx),
                    sources::Changed::Setting(id) => self.reload_source(&ctx, &id),
                }
                task.map(Message::Sources)
            }
            Message::Key(event) => self.key(event),
            Message::Resized(size) => {
                self.window = size;
                let viewport = self.window_size();
                let tasks = self.tabs.iter_mut().filter_map(|tab| {
                    let id = tab.id;
                    Some(tab.reader.as_mut()?.set_window(id, viewport))
                });
                let mode = window::mode().map(Message::WindowMode);
                Task::batch(tasks.chain([mode]).collect::<Vec<_>>())
            }
            Message::Scale(scale) => {
                self.scale = scale;
                let tasks = self.tabs.iter_mut().filter_map(|tab| {
                    let id = tab.id;
                    tab.reader.as_mut()?.set_scale(id, scale, &self.rt)
                });
                Task::batch(tasks.collect::<Vec<_>>())
            }
            Message::WindowMode(mode) => {
                for reader in self.tabs.iter_mut().filter_map(|t| t.reader.as_mut()) {
                    reader.set_fullscreen(mode == window::Mode::Fullscreen);
                }
                Task::none()
            }
            Message::Dismiss => {
                self.notes.clear();
                Task::none()
            }
            Message::OpenLocal(path) => {
                let Some(item) = self.shelf_local.iter().find(|l| l.series.path() == path) else {
                    return Task::none();
                };
                if let Some(id) = item.id
                    && self.library.iter().any(|e| e.series.id == id)
                {
                    return self.update(Message::OpenEntry { id, read: false });
                }
                let series = item.series.clone();
                self.open_local(&ctx, series, None)
            }
            Message::Rescan => self.rescan(),
            Message::Scanned(found) => {
                self.shelf_local = found
                    .into_iter()
                    .map(|series| LocalItem {
                        id: found_id(&ctx, &series),
                        series,
                    })
                    .collect();
                self.want_local_covers()
            }
            Message::Watch(watch::Change::Changed) => self.rescan(),
            Message::Watch(watch::Change::Unwatched(note)) => {
                if self.unwatched.insert(note.clone()) {
                    self.notes.push(note);
                }
                Task::none()
            }
            Message::Config(setting) => self.set_config(setting),
            Message::PickFolder(folder) => {
                let title = match folder {
                    Folder::Library => "Add a library folder",
                    Folder::Downloads => "Download chapters to",
                };
                let pick = rfd::AsyncFileDialog::new().set_title(title).pick_folder();
                Task::perform(pick, move |picked| {
                    Message::Picked(folder, picked.map(|f| f.path().to_path_buf()))
                })
            }
            Message::Picked(_, None) => Task::none(),
            Message::Picked(Folder::Library, Some(dir)) => {
                let mut folders = self.library_folders();
                let dir = collapse_home(&dir);
                if folders.contains(&dir) {
                    return Task::none();
                }
                folders.push(dir);
                self.set_config(Setting::Library(folders))
            }
            Message::Picked(Folder::Downloads, Some(dir)) => {
                self.set_config(Setting::DownloadDir(Some(collapse_home(&dir))))
            }
            Message::RemoveFolder(i) => {
                let mut folders = self.library_folders();
                if i >= folders.len() {
                    return Task::none();
                }
                folders.remove(i);
                self.set_config(Setting::Library(folders))
            }
            Message::SettingsPane(pane) => {
                self.settings_pane = pane;
                Task::none()
            }
            Message::ViewerDraft(draft) => {
                self.viewer_draft = draft;
                Task::none()
            }
            Message::Tracking(msg) => {
                let Some(file) = self.paths.as_ref().map(|p| p.tracking_file.clone()) else {
                    return Task::none();
                };
                let (task, outcome) = self.tracking.update(msg, &file, &self.rt);
                let next = match outcome {
                    tracking::Outcome::Nothing => Task::none(),
                    tracking::Outcome::Account => self.restart_tracking(),
                    tracking::Outcome::Sync => self.sync_list(&ctx),
                };
                Task::batch([task.map(Message::Tracking), next])
            }
            Message::Backup(backup::Msg::Restore) => self.restore_backup(&ctx),
            Message::Backup(msg) => {
                let Some(paths) = self.paths.clone() else {
                    return Task::none();
                };
                let installed = matches!(msg, backup::Msg::Installed(_));
                let task = self.backup.update(msg, &paths, &ctx.db, &self.rt);
                if installed {
                    self.reload_sources(&ctx);
                }
                task.map(Message::Backup)
            }
            Message::LinkMatches(series, matches) => {
                let Some(p) = self
                    .tab_of(series)
                    .and_then(|i| self.tabs[i].series.linking.as_mut())
                else {
                    return Task::none();
                };
                p.matches = Some(matches);
                p.selected = 0;
                let Some(covers) = self.covers.clone() else {
                    return Task::none();
                };
                let wanted: Vec<(i64, String)> = p
                    .found()
                    .iter()
                    .filter_map(|m| Some((m.id, m.cover.clone()?)))
                    .collect();
                Task::batch(wanted.into_iter().map(|(entry, url)| {
                    let covers = covers.clone();
                    let job = self.rt.spawn(async move { covers.poster(&url).await });
                    Task::perform(job, move |poster| {
                        Message::Poster(series, entry, poster.ok().flatten())
                    })
                }))
            }
            Message::Poster(series, entry, poster) => {
                if let (Some(p), Some(poster)) = (
                    self.tab_of(series)
                        .and_then(|i| self.tabs[i].series.linking.as_mut()),
                    poster,
                ) {
                    p.posters.insert(entry, poster);
                }
                Task::none()
            }
            Message::ChangeLink(series) => match self.tab_of(series) {
                Some(i) => self.ask_link(&ctx, i, true),
                None => Task::none(),
            },
            Message::LinkLater(series) => {
                let Some(i) = self.tab_of(series) else {
                    return Task::none();
                };
                self.tabs[i].series.linking = None;
                if self.tabs[i].series.link.is_none() {
                    self.not_now.insert(series);
                }
                Task::none()
            }
            Message::Link(series, choice) => {
                let (Some(t), Some(i)) = (&ctx.tracking, self.tab_of(series)) else {
                    return Task::none();
                };
                self.tabs[i].series.linking = None;
                let title = self.tabs[i].series.series.title.clone();
                if let Err(e) = record(&ctx.db, t, series, &title, &choice) {
                    self.notes
                        .push(format!("couldn't save the AniList entry: {e:#}"));
                    return Task::none();
                }
                self.tabs[i].series.link =
                    ctx.db.link(series, ANILIST, &t.account()).ok().flatten();
                if !matches!(choice, LinkChoice::Link(_)) {
                    return Task::none();
                }
                if let Err(e) = t.read(&ctx.db, series) {
                    self.notes.push(format!("{e:#}"));
                }
                Task::batch([self.pull(&ctx, i), self.send_to_list(&ctx, series)])
            }
            Message::Listed(listed) => self.took_in_list(&ctx, listed),
            Message::ListSent(sent) => {
                self.tracking.syncing = false;
                match sent {
                    Ok(sent) => {
                        self.tracking.notice = Some(synced_note(self.tracking.joined, sent));
                    }
                    Err(e) => self.tracking.error = Some(e),
                }
                Task::none()
            }
            Message::Sent(sent) => {
                if let Err(e) = sent {
                    self.notes
                        .push(format!("Couldn't put it on your AniList list: {e}"));
                }
                Task::none()
            }
            Message::Pulled(series, entry, pulled) => {
                let remote = match pulled {
                    Ok(remote) => remote,
                    Err(note) => {
                        self.notes.extend(note);
                        return Task::none();
                    }
                };
                let (Some(t), Some(i)) = (&ctx.tracking, self.tab_of(series)) else {
                    return Task::none();
                };
                let Some(group) = &self.tabs[i].series.group else {
                    return Task::none();
                };
                let chapters = all_chapters(group);
                let taken = take_in(&ctx.db, t, series, &chapters, entry, remote)
                    .and_then(|()| ctx.db.progress(series));
                match taken {
                    Ok(progress) => self.tabs[i].series.progress = progress,
                    Err(e) => self
                        .notes
                        .push(format!("couldn't take in AniList's progress: {e:#}")),
                }
                Task::none()
            }
        }
    }

    /// Asks AniList for its number for the series in tab `i`, once its chapters are known,
    /// when it's linked to an entry.
    fn pull(&self, ctx: &Ctx, i: usize) -> Task<Message> {
        let series = self.tabs[i].series.series.id;
        let (Some(t), Some(entry)) = (&ctx.tracking, linked_anilist(ctx, series)) else {
            return Task::none();
        };
        let Ok(unit) = Unit::of(&ctx.db, series) else {
            return Task::none();
        };
        let tracker = t.tracker.clone();
        let job = self.rt.spawn(async move {
            with_timeout(tracker.entry(entry, unit))
                .await
                .map(|e| e.progress.unwrap_or(0))
                // Only an expired login or a rate limit is worth a note: offline, reading
                // goes on and the queue catches up later.
                .map_err(|e| {
                    e.downcast_ref::<hon_core::track::TrackError>()
                        .map(ToString::to_string)
                })
        });
        Task::perform(job, move |r| {
            Message::Pulled(series, entry, r.unwrap_or(Err(None)))
        })
    }

    /// Starts tracking again with the login saved now, or none, after logging in or out;
    /// a login brings the AniList list into the library.
    fn restart_tracking(&mut self) -> Task<Message> {
        let (Ok(old), Some(paths)) = (&self.ctx, &self.paths) else {
            return Task::none();
        };
        let tracking = {
            let _inside = self.rt.enter();
            Tracking::start(paths)
        };
        let built = tracking.and_then(|tracking| {
            Ok(Ctx {
                sources: Vec::new(),
                db: Db::open(&paths.db_file)?,
                config: old.config.clone(),
                tracking,
            })
        });
        match built {
            Ok(ctx) => {
                let ctx = Rc::new(ctx);
                if let Some(latest) = &self.latest {
                    *latest.borrow_mut() = ctx.clone();
                }
                let account = ctx.tracking.as_ref().map(Tracking::account);
                for tab in &mut self.tabs {
                    tab.series.linking = None;
                    tab.series.link = account
                        .as_ref()
                        .and_then(|a| ctx.db.link(tab.series.series.id, ANILIST, a).ok().flatten());
                }
                self.ctx = Ok(ctx.clone());
                self.sync_list(&ctx)
            }
            Err(e) => {
                self.tracking.error = Some(format!("{e:#}"));
                Task::none()
            }
        }
    }

    /// When reading the series in tab `i` starts and it was never picked while logged in,
    /// asks which AniList entry it is over the reader, as the terminal app does.
    fn ask_first(&mut self, ctx: &Ctx, i: usize) -> Task<Message> {
        if self.not_now.contains(&self.tabs[i].series.series.id) {
            return Task::none();
        }
        self.ask_link(ctx, i, false)
    }

    /// Asks which AniList entry the series in tab `i` is, when logged in: when it was
    /// never picked, as the terminal app does the first time a series opens, or always with
    /// `change`.
    fn ask_link(&mut self, ctx: &Ctx, i: usize, change: bool) -> Task<Message> {
        let view = &mut self.tabs[i].series;
        let Some(t) = &ctx.tracking else {
            return Task::none();
        };
        view.link = ctx
            .db
            .link(view.series.id, ANILIST, &t.account())
            .ok()
            .flatten();
        let Some(group) = &view.group else {
            return Task::none();
        };
        if view.linking.is_some() || (view.link.is_some() && !change) {
            return Task::none();
        }
        let (series, title) = (view.series.id, group.title.clone());
        view.linking = Some(tracking::Picking::new(series, title.clone()));
        let tracker = t.tracker.clone();
        let job = self.rt.spawn(async move {
            with_timeout(tracker.search(&title, kind_of(series)))
                .await
                .map_err(|e| note(&e))
        });
        Task::perform(job, move |r| {
            Message::LinkMatches(series, r.unwrap_or_else(|e| Err(e.to_string())))
        })
    }

    /// Fetches the AniList list, to take it into the library and put the library on it.
    fn sync_list(&mut self, ctx: &Ctx) -> Task<Message> {
        let Some(t) = &ctx.tracking else {
            return Task::none();
        };
        if self.tracking.syncing {
            return Task::none();
        }
        self.tracking.syncing = true;
        let (tracker, account) = (t.tracker.clone(), t.account());
        let job = self.rt.spawn(async move {
            match tokio::time::timeout(LIST_TIMEOUT, tracker.list(&account)).await {
                Ok(listed) => listed.map_err(|e| note(&e)),
                Err(_) => Err("AniList didn't send your list in time".to_string()),
            }
        });
        Task::perform(job, |r| {
            Message::Listed(r.unwrap_or_else(|e| Err(e.to_string())))
        })
    }

    /// Takes the AniList list's new entries into the library, then puts the linked library
    /// series it doesn't have on it.
    fn took_in_list(&mut self, ctx: &Ctx, listed: Result<Vec<Listed>, String>) -> Task<Message> {
        let Some(t) = &ctx.tracking else {
            self.tracking.syncing = false;
            return Task::none();
        };
        let account = t.account();
        let key = format!("{ANILIST}:{account}");
        let seen: HashSet<i64> = self
            .prefs
            .tracked_lists
            .get(&key)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let before = ctx.db.library_series().map(|l| l.len()).unwrap_or(0);
        let missing = listed.and_then(|listed| {
            let taken = take_in_list(&ctx.db, ANILIST, &account, &listed, &seen)
                .map_err(|e| format!("{e:#}"))?;
            if !taken.is_empty() {
                self.prefs
                    .tracked_lists
                    .entry(key)
                    .or_default()
                    .extend(taken);
                self.save_prefs();
            }
            let on_list: HashSet<i64> = listed.iter().map(|l| l.id).collect();
            missing_from_list(&ctx.db, ANILIST, &account, &on_list).map_err(|e| format!("{e:#}"))
        });
        let missing = match missing {
            Ok(missing) => missing,
            Err(e) => {
                self.tracking.syncing = false;
                self.tracking.error = Some(e);
                return Task::none();
            }
        };
        let after = ctx.db.library_series().map(|l| l.len()).unwrap_or(0);
        self.tracking.joined = after.saturating_sub(before);
        let library = self.refresh_library();
        let tracker = t.tracker.clone();
        let job = self.rt.spawn(async move {
            let mut sent = 0;
            for (id, unit, number, status) in missing {
                with_timeout(tracker.save(id, unit, number, status))
                    .await
                    .map_err(|e| note(&e))?;
                sent += 1;
            }
            Ok(sent)
        });
        let sent = Task::perform(job, |r| {
            Message::ListSent(r.unwrap_or_else(|e| Err(e.to_string())))
        });
        Task::batch([library, sent])
    }

    /// What a restore has to wait for: work under way that would end up in the restored
    /// library.
    pub fn restore_waits_for(&self) -> Option<&'static str> {
        if self.downloads.pending() > 0 {
            return Some("Waiting for your downloads to finish.");
        }
        if self.checking.is_some() {
            return Some("Waiting for hon to finish looking for new chapters.");
        }
        if self.tracking.syncing {
            return Some("Waiting for hon to finish syncing with AniList.");
        }
        if self.sources_page.as_ref().is_some_and(|p| p.is_busy()) {
            return Some("Waiting for a source to finish installing.");
        }
        if self.exporting.is_some() {
            return Some("Waiting for your EPUB to be written.");
        }
        None
    }

    /// Why hon can't restart into an update yet: work under way that would be cut short, and
    /// isn't picked up again when hon starts. A restore itself is one go on the UI thread;
    /// installing its sources afterwards isn't.
    fn restart_waits_for(&self) -> Option<String> {
        match self.downloads.pending() {
            0 => {}
            n => {
                let chapters = match n {
                    1 => "a chapter is".to_string(),
                    n => format!("{n} chapters are"),
                };
                return Some(format!(
                    "Restarting now would lose downloads: {chapters} still on the way. Wait for \
                     them, or stop them under Downloads."
                ));
            }
        }
        let installing = self.sources_page.as_ref().is_some_and(|p| p.is_busy());
        let busy = self
            .backup
            .busy_with()
            .or(installing.then_some("installing a source"))
            .or(self.exporting.is_some().then_some("exporting an EPUB"))
            .or(self.getting_font.then_some("downloading a font"))?;
        Some(format!("hon is still {busy}. Restart once that's done."))
    }

    /// Restores the backup chosen in the settings and starts over with it. All in one go on
    /// the UI thread: a message in between could save what's still in memory over it.
    fn restore_backup(&mut self, ctx: &Ctx) -> Task<Message> {
        if self.restore_waits_for().is_some() {
            return Task::none();
        }
        let (Some(r), Some(in_use), Some(paths)) =
            (self.backup.ready(), &mut self.in_use, &self.paths)
        else {
            return Task::none();
        };
        let restored = in_use.alone().and_then(|alone| {
            r.backup
                .restore(paths, &ctx.db, &r.choices(), &r.from, &alone)
        });
        let report = match restored {
            Ok(report) => report,
            Err(e) => {
                self.backup.failed(format!("Nothing was restored: {e:#}"));
                return Task::none();
            }
        };
        let paths = paths.clone();
        let reloaded = match self.start_over(paths.clone()) {
            Ok(task) => task,
            Err(e) => {
                self.backup.failed(format!(
                    "The backup is restored, but hon couldn't open it; quit hon and start it \
                     again: {e:#}"
                ));
                return Task::none();
            }
        };
        let install = self.backup.restored(&report, &paths, &self.rt);
        Task::batch([reloaded, install.map(Message::Backup)])
    }

    /// Reads all of hon's files again, as when it opens, and stays on the same screen.
    fn start_over(&mut self, paths: Paths) -> anyhow::Result<Task<Message>> {
        let mut started = {
            let _inside = self.rt.enter();
            start_in(paths)?
        };
        if let Some(latest) = &self.latest {
            *latest.borrow_mut() = started.ctx.clone();
            started.latest = latest.clone();
        }
        let app = App::assemble(Ok(started), &Launch::default(), self.rt.clone());
        let old = std::mem::replace(self, app);
        // Answers still on their way to the old tabs and search mustn't reach new ones.
        self.next_tab = old.next_tab;
        self.generation = old.generation + 1;
        self.backup = old.backup;
        self.downloads = old.downloads;
        self.new_version = old.new_version;
        self.window = old.window;
        self.scale = old.scale;
        self.screen = old.screen;
        self.settings_pane = old.settings_pane;
        Ok(self.begin(Launch::default()))
    }

    pub fn backup(&self) -> &backup::Page {
        &self.backup
    }

    /// Puts the library series on the AniList list when it's linked and not on it yet, but
    /// not a restored one before it's read again.
    fn send_to_list(&self, ctx: &Ctx, series: i64) -> Task<Message> {
        let (Some(t), Some(id)) = (&ctx.tracking, linked_anilist(ctx, series)) else {
            return Task::none();
        };
        if !self.in_library(series) || ctx.db.tracking_held(series).unwrap_or(true) {
            return Task::none();
        }
        let number = local_number(&ctx.db, series).unwrap_or(0);
        let Ok(unit) = Unit::of(&ctx.db, series) else {
            return Task::none();
        };
        let tracker = t.tracker.clone();
        let job = self.rt.spawn(async move {
            let entry = with_timeout(tracker.entry(id, unit)).await?;
            if entry.progress.is_none() {
                with_timeout(tracker.save(id, unit, number, first_status(number))).await?;
            }
            anyhow::Ok(())
        });
        Task::perform(job, |r| {
            Message::Sent(match r {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(note(&e)),
                Err(e) => Err(e.to_string()),
            })
        })
    }

    pub fn tracking(&self) -> &tracking::Page {
        &self.tracking
    }

    /// Whether AniList is logged in to.
    pub fn logged_in(&self) -> bool {
        self.ctx.as_ref().is_ok_and(|c| c.tracking.is_some())
    }

    /// The library folders as the config file should list them.
    fn library_folders(&self) -> Vec<String> {
        self.config
            .iter()
            .flat_map(|c| &c.library)
            .map(|p| collapse_home(p))
            .collect()
    }

    /// Saves a key of `config.toml` and takes in the result: new library folders are read
    /// and watched right away.
    fn set_config(&mut self, setting: Setting) -> Task<Message> {
        let Some(paths) = &self.paths else {
            return Task::none();
        };
        let saved = hon::config::save(paths, &setting).and_then(|()| Config::load(paths));
        let config = match saved {
            Ok(config) => config,
            Err(e) => {
                self.notes.push(format!("Couldn't save the setting: {e:#}"));
                return Task::none();
            }
        };
        self.viewer_draft = config.viewer.clone().unwrap_or_default();
        let roots = config.local_roots();
        self.config = Some(config);
        let Some(local) = &self.local else {
            return Task::none();
        };
        if local.roots() == roots {
            return Task::none();
        }
        if let Some(novels) = &self.novels {
            novels.set_roots(roots.clone());
        }
        local.set_roots(roots);
        self.rescan()
    }

    fn download_dir(&self) -> PathBuf {
        self.config
            .as_ref()
            .map(|c| c.download_dir.clone())
            .unwrap_or_default()
    }

    fn format(&self) -> hon_core::download::Format {
        self.config.as_ref().map(|c| c.format).unwrap_or_default()
    }

    fn on_download(&mut self, msg: downloads::Msg) -> Task<Message> {
        use downloads::Msg;
        match msg {
            Msg::Progress(id, done, total) => self.downloads.progress(id, done, total),
            Msg::Done(id, result) => {
                if let Some(job) = self.downloads.finish(id, &result)
                    && result.is_ok()
                {
                    self.downloaded_into(job.series);
                }
            }
            Msg::Cancel(id) => {
                self.downloads.cancel(id);
            }
            Msg::Retry(id) => self.downloads.retry(id),
            Msg::ClearFailed => self.downloads.failed.clear(),
        }
        self.start_download()
    }

    /// Starts the next chapter waiting, when none is downloading.
    fn start_download(&mut self) -> Task<Message> {
        let sources: Vec<Arc<dyn Source>> = self.plugin_sources().into_iter().cloned().collect();
        let (dir, format) = (self.download_dir(), self.format());
        self.downloads
            .start(&self.rt, &sources, dir, format)
            .map(Message::Download)
    }

    /// Shows a chapter of series `id` that finished downloading.
    fn downloaded_into(&mut self, id: i64) {
        let dir = self.download_dir();
        for tab in &mut self.tabs {
            let view = &mut tab.series;
            if view.series.id == id {
                view.downloads = downloaded(&dir, &view.series.title, view.series.kind());
                view.rebuild();
            }
        }
        self.refresh_updates();
    }

    /// Reads the new chapters again, and which are downloaded.
    fn refresh_updates(&mut self) {
        let Ok(ctx) = &self.ctx else {
            return;
        };
        let (dir, format) = (self.download_dir(), self.format());
        match ctx.db.new_chapters(UPDATES_SHOWN) {
            Ok(new) => {
                self.updates = new
                    .into_iter()
                    .map(|c| {
                        let format = format.for_kind(c.series.kind());
                        let here = existing_download(&dir, &c.series.title, c.chapter, format);
                        (c, here.is_some())
                    })
                    .collect();
            }
            Err(e) => self.notes.push(format!("{e:#}")),
        }
    }

    /// Whether starting hon should look for new chapters.
    fn check_due(&self) -> bool {
        self.prefs.check_on_start
            && self
                .prefs
                .checked_at
                .is_none_or(|at| hon_core::db::now() - at >= CHECK_EVERY)
    }

    /// Looks every library series up on its sources, a few at a time, for new chapters.
    fn check_updates(&mut self) -> Task<Message> {
        let Ok(ctx) = self.ctx.clone() else {
            return Task::none();
        };
        if self.checking.is_some() {
            return Task::none();
        }
        let series = match ctx.db.library_series() {
            Ok(series) => series,
            Err(e) => {
                self.notes.push(format!("{e:#}"));
                return Task::none();
            }
        };
        let sources: Vec<Arc<dyn Source>> = self.plugin_sources().into_iter().cloned().collect();
        if series.is_empty() || sources.is_empty() {
            return Task::none();
        }
        self.checking = Some(Checking {
            done: 0,
            total: series.len(),
            found: 0,
        });
        let turns = Arc::new(tokio::sync::Semaphore::new(CHECKS_AT_ONCE));
        let tasks: Vec<Task<Message>> = series
            .into_iter()
            .map(|s| {
                let entries = known_entries(&ctx, &sources, s.id);
                let (sources, turns) = (of_kind(sources.clone(), s.kind()), turns.clone());
                let job = self.rt.spawn(async move {
                    let _turn = turns.acquire_owned().await;
                    if entries.is_empty() {
                        Looked::Searched(Arc::new(search_all(&sources, &s.title).await))
                    } else {
                        Looked::Known(known(&entries, &s.title).await)
                    }
                });
                let id = s.id;
                Task::perform(job, move |looked| {
                    Message::Checked(id, Box::new(looked.unwrap_or(Looked::Known(None))))
                })
            })
            .collect();
        Task::batch(tasks)
    }

    /// Reads the library folders again, off the UI thread.
    fn rescan(&self) -> Task<Message> {
        let (Some(local), Some(novels)) = (&self.local, self.novels.clone()) else {
            return Task::none();
        };
        let roots = local.roots();
        let comics = self
            .rt
            .spawn_blocking(move || hon_core::local::scan(&roots));
        let job = self.rt.spawn(async move {
            let comics = comics.await.unwrap_or_default();
            let novels = novels.series().await.unwrap_or_default();
            let mut found: Vec<OnDisk> = comics.into_iter().map(OnDisk::Comic).collect();
            if !novels.is_empty() {
                found.extend(novels.into_iter().map(OnDisk::Novel));
                found.sort_by_cached_key(|s| s.title().to_lowercase());
            }
            found
        });
        Task::perform(job, |found| Message::Scanned(found.unwrap_or_default()))
    }

    /// Covers for the library folders' series: a cover image in the folder, else AniList's,
    /// else the first page.
    fn want_local_covers(&mut self) -> Task<Message> {
        let Some(covers) = self.covers.clone() else {
            return Task::none();
        };
        let anilist = self.prefs.covers;
        let mut tasks = Vec::new();
        for item in &self.shelf_local {
            let key = cover_key(item.series.kind(), item.series.title());
            let pending_or_found = match self.cover_cache.get(&key) {
                Some(Some(cover)) => cover.image.is_some(),
                Some(None) => true,
                None => false,
            };
            // A folder's own cover file beats AniList's, even one already showing.
            let own = item.series.has_own_cover();
            if (pending_or_found && !own) || !self.local_covers.insert(key.clone()) {
                continue;
            }
            self.cover_cache.entry(key.clone()).or_insert(None);
            let covers = covers.clone();
            let series = item.series.clone();
            let job = self.rt.spawn({
                let key = key.clone();
                async move { covers.local(&key, &series, anilist).await }
            });
            tasks.push(Task::perform(job, move |cover| {
                Message::CoverLoaded(key.clone(), Box::new(cover.unwrap_or_default()))
            }));
        }
        Task::batch(tasks)
    }

    /// Opens a series from the library folders, and the reader at `at` (a chapter of
    /// `series` and the page) when given.
    fn open_local(
        &mut self,
        ctx: &Ctx,
        series: OnDisk,
        at: Option<(ChapterNo, Option<u32>)>,
    ) -> Task<Message> {
        let number = at.map(|(n, _)| n);
        let view = match open_series(&ctx.db, series.group(), &self.download_dir()) {
            Ok(view) => view,
            Err(e) => {
                self.notes.push(format!("{e:#}"));
                return Task::none();
            }
        };
        let wanted = Wanted::of(&view.series);
        let id = view.series.id;
        let index = number.and_then(|n| view.chapters().iter().position(|c| c.number == n));
        let page = match (number, at.and_then(|(_, page)| page)) {
            (_, Some(page)) => page,
            (Some(n), None) => view.page_in(n),
            (None, None) => 0,
        };
        // `index` counts in this list, not in the one a tab open already has.
        if index.is_some()
            && let Some(i) = self.tab_of(id)
        {
            self.tabs[i].series.group = None;
        }
        self.show(view);
        for item in &mut self.shelf_local {
            if item.series.path() == series.path() {
                item.id = Some(id);
            }
        }
        let mut tasks = vec![self.want_art(wanted)];
        if let Some(index) = index {
            tasks.push(self.open_reader(index, page));
        }
        // A novel's come with its books.
        let OnDisk::Comic(series) = series else {
            return Task::batch(tasks);
        };
        // Reading them opens every file, so not here on the UI thread.
        let titled = self.rt.spawn_blocking(move || {
            let mut series = series;
            series.read_titles();
            series
        });
        tasks.push(Task::perform(titled, move |series| match series {
            Ok(series) => Message::Titled(id, Box::new(series)),
            Err(_) => Message::Ignore,
        }));
        Task::batch(tasks)
    }

    /// Finds a library series' chapters: from the sources it was found on before when
    /// there are any, else by searching every source.
    fn look_up(&self, ctx: &Ctx, id: i64, read: bool, title: String) -> Task<Message> {
        let entries = known_entries(ctx, &self.sources, id);
        if entries.is_empty() {
            return self.search_series(id, read, title);
        }
        let job = self.rt.spawn(async move { known(&entries, &title).await });
        Task::perform(job, move |group| {
            Message::Known(id, read, group.ok().flatten().map(Box::new))
        })
    }

    /// [`App::look_up`], not reading, after `wait` if any: for a restored tab whose reader
    /// opens from saved chapters, so its pages go first.
    fn look_up_after(
        &self,
        ctx: &Ctx,
        id: i64,
        title: String,
        wait: Option<std::time::Duration>,
    ) -> Task<Message> {
        let Some(wait) = wait else {
            return self.look_up(ctx, id, false, title);
        };
        let entries = known_entries(ctx, &self.sources, id);
        if entries.is_empty() {
            return self.search_series(id, false, title);
        }
        let job = self.rt.spawn(async move {
            tokio::time::sleep(wait).await;
            known(&entries, &title).await
        });
        Task::perform(job, move |group| {
            Message::Known(id, false, group.ok().flatten().map(Box::new))
        })
    }

    /// Loads the installed plugins again, after one was installed, updated or removed.
    fn reload_sources(&mut self, ctx: &Ctx) {
        let Some(page) = &self.sources_page else {
            return;
        };
        let _inside = self.rt.enter();
        match installed_sources(&ctx.db, page.plugins_dir()) {
            Ok(mut sources) => {
                sources.extend(self.local.iter().map(|l| l.clone() as Arc<dyn Source>));
                sources.extend(self.novels.iter().map(|n| n.clone() as Arc<dyn Source>));
                self.sources = sources;
            }
            Err(e) => self.notes.push(format!("{e:#}")),
        }
        self.browse.forget(None);
        self.show_source_settings();
    }

    /// Loads one installed plugin again, to run with the settings saved for it now.
    fn reload_source(&mut self, ctx: &Ctx, id: &str) {
        let Some(page) = &self.sources_page else {
            return;
        };
        let _inside = self.rt.enter();
        match Store::new(&ctx.db, page.plugins_dir()).load_source(id) {
            Ok(source) => {
                if let Some(old) = self.sources.iter_mut().find(|s| s.id().slug() == id) {
                    *old = source;
                }
            }
            Err(e) => self.notes.push(format!("{e:#}")),
        }
        self.browse.forget(Some(id));
        self.show_source_settings();
    }

    /// Hands the Sources screen what each source can be set to, and is.
    fn show_source_settings(&mut self) {
        if let Some(page) = &mut self.sources_page {
            page.take_settings(&self.sources);
        }
    }

    fn search_series(&self, id: i64, read: bool, title: String) -> Task<Message> {
        let sources = of_kind(self.sources.clone(), kind_of(id));
        let job = self
            .rt
            .spawn(async move { search_all(&sources, &title).await });
        Task::perform(job, move |outcome| {
            Message::Found(id, read, outcome.map(Arc::new).map_err(|e| e.to_string()))
        })
    }

    /// Opens the reader in the tab shown, at chapter `index` of its series and `page`.
    fn open_reader(&mut self, index: usize, page: u32) -> Task<Message> {
        match self.active {
            Some(tab) => self.open_reader_in(tab, index, page),
            None => Task::none(),
        }
    }

    /// Picks up reading the series in tab `tab` where it was left.
    fn continue_in(&mut self, tab: usize) -> Task<Message> {
        let Some(t) = self.tabs.get_mut(tab) else {
            return Task::none();
        };
        t.resume = false;
        t.opening = false;
        let at = match t.open_at.take() {
            Some(n) => match t.series.chapters().iter().position(|c| c.number == n) {
                Some(index) => Some((index, t.series.page_in(n))),
                None => {
                    let chapter = views::common::place_mid(n);
                    let note = format!("{} has no {chapter} here.", t.series.series.title);
                    self.notes.push(note);
                    return Task::none();
                }
            },
            None => t.series.resume(),
        };
        match at {
            Some((index, page)) => self.open_reader_in(tab, index, page),
            None => Task::none(),
        }
    }

    /// Opens what hon-gui was started with, or another hon-gui handed over.
    fn launch(&mut self, ctx: &Ctx, launch: Launch) -> Task<Message> {
        if !launch.paths.is_empty() {
            let mut tasks = Vec::new();
            for (i, path) in launch.paths.iter().enumerate() {
                tasks.push(self.open_path(ctx, path, launch.page.filter(|_| i == 0)));
            }
            return Task::batch(tasks);
        }
        if launch.query.is_empty() {
            return Task::none();
        }
        let chapter = launch.chapter.as_deref().and_then(ChapterNo::parse_key);
        let key = [normalize_title(&launch.query)];
        let find = |kind| ctx.db.find_series_of(kind, &key).ok().flatten();
        // The manga unless told otherwise, as in the terminal.
        let known = match launch.novel {
            true => find(Kind::Novel),
            false => find(Kind::Manga).or_else(|| find(Kind::Novel)),
        };
        if launch.read
            && let Some(id) = known
        {
            return self.open_by_id(ctx, id, true, chapter);
        }
        self.query = launch.query;
        let search = self.update(Message::Search);
        self.read_first = launch.read;
        self.read_at = chapter;
        search
    }

    /// Opens a comic file or folder: as part of its series when it's in a library folder,
    /// else with the files next to it as the other chapters.
    fn open_path(&mut self, ctx: &Ctx, path: &Path, page: Option<u32>) -> Task<Message> {
        let epub = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("epub"));
        if epub && path.is_file() {
            let novels = match &self.novels {
                Some(novels) => novels.clone(),
                None => Arc::new(LocalNovels::new(Vec::new())),
            };
            let file = path.to_path_buf();
            let job = {
                let file = file.clone();
                self.rt.spawn(async move { novels.holding(&file).await })
            };
            return Task::perform(job, move |found| {
                let found = match found {
                    Ok(found) => found.map_err(|e| format!("{e:#}")),
                    Err(e) => Err(e.to_string()),
                };
                Message::OpenEpub(file, found.map(|s| s.map(Box::new)))
            });
        }
        let roots = self.local.as_ref().map(|l| l.roots()).unwrap_or_default();
        match hon_core::local::locate(path, &roots) {
            Some((series, at)) => {
                let at = at.and_then(|i| Some((series.chapters.get(i)?.number, page)));
                self.open_local(ctx, OnDisk::Comic(series), at)
            }
            None => {
                self.notes.push(format!(
                    "There's nothing hon can read at {}.",
                    path.display()
                ));
                Task::none()
            }
        }
    }

    /// Reads the EPUB at `path`, a volume of `found`: on from where reading it was left.
    fn open_epub(
        &mut self,
        ctx: &Ctx,
        path: &Path,
        found: Result<Option<Box<NovelSeries>>, String>,
    ) -> Task<Message> {
        let nothing = || format!("There's nothing hon can read at {}.", path.display());
        let series = match found {
            Ok(Some(series)) => OnDisk::Novel(*series),
            Ok(None) => {
                self.notes.push(nothing());
                return Task::none();
            }
            Err(e) => {
                self.notes.push(e);
                return Task::none();
            }
        };
        let file = std::path::absolute(path).unwrap_or(path.to_path_buf());
        let group = series.group();
        let mut numbers = Vec::new();
        for ch in group.sources.iter().flat_map(|s| &s.chapters) {
            if hon_core::novels::chapter_file(ch).is_some_and(|p| p == file) {
                numbers.push(ch.number);
            }
        }
        let id = found_id(ctx, &series);
        let mut progress = id
            .and_then(|id| ctx.db.progress(id).ok())
            .unwrap_or_default();
        progress.retain(|n, _| numbers.contains(n));
        let Some(at) = resume_chapter(&numbers, &progress).or(numbers.first().copied()) else {
            self.notes.push(nothing());
            return Task::none();
        };
        self.open_local(ctx, series, Some((at, None)))
    }

    /// Asks where the novel shown goes, exported as one EPUB.
    fn ask_export(&mut self, which: views::Batch) -> Task<Message> {
        let Some(view) = self.series() else {
            return Task::none();
        };
        let id = view.series.id;
        let numbers: Vec<ChapterNo> = view.to_export(which).map(|c| c.number).collect();
        let title = hon_core::download::book_title(&view.series.title, &numbers);
        let name = format!("{}.epub", hon_core::download::sanitize(&title));
        let pick = rfd::AsyncFileDialog::new()
            .set_title("Export as EPUB")
            .set_file_name(name)
            .add_filter("EPUB", &["epub"])
            .save_file();
        Task::perform(pick, move |picked| {
            Message::ExportTo(id, which, picked.map(|f| f.path().to_path_buf()))
        })
    }

    fn export(&mut self, id: i64, which: views::Batch, dest: PathBuf) -> Task<Message> {
        use futures::StreamExt;
        let Some(tab) = self.tab_of(id) else {
            return Task::none();
        };
        let view = &self.tabs[tab].series;
        let (source, _) = self.source_of(view);
        let chapters: Vec<(Arc<dyn Source>, ChapterRef)> = view
            .to_export(which)
            .map(|c| (source.clone(), c.clone()))
            .collect();
        let title = view.series.title.clone();
        let cover = self.cover(Kind::Novel, &title).and_then(|c| c.file.clone());
        let total = chapters.len();
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let to = dest.clone();
        let work = async move {
            let cover = match cover {
                Some(file) => tokio::fs::read(file).await.ok(),
                None => None,
            };
            let written = hon_core::download::export(
                &title,
                &chapters,
                cover.as_deref(),
                &to,
                move |done, _| {
                    let _ = tx.unbounded_send(ExportStep::At(done));
                },
            );
            ExportStep::Done(written.await.map_err(|e| format!("{e:#}")))
        };
        let steps = futures::stream::select(rx, futures::stream::once(work));
        let (task, handle) = Task::run(steps.boxed(), Message::Exported).abortable();
        self.exporting = Some(Exporting {
            series: id,
            done: 0,
            total,
            dest,
            _task: handle.abort_on_drop(),
        });
        task
    }

    /// Opens series `id` in a tab; with `read`, reads it at chapter `at`, or where reading
    /// left off.
    fn open_by_id(
        &mut self,
        ctx: &Ctx,
        id: i64,
        read: bool,
        at: Option<ChapterNo>,
    ) -> Task<Message> {
        if let Some(i) = self.tab_of(id) {
            let shown = self.select_tab(Some(i));
            if !read {
                return shown;
            }
            let tab = &mut self.tabs[i];
            if at.is_none() && tab.reader.is_some() {
                return shown;
            }
            tab.open_at = at;
            let looking_up = tab.series.group.is_none() && tab.series.failed.is_none();
            if looking_up && at.is_none_or(|n| !tab.series.downloaded(n)) {
                // The chapters aren't known yet; the look-up underway opens it.
                tab.resume = true;
                tab.opening = true;
                return shown;
            }
            return Task::batch([shown, self.continue_in(i)]);
        }
        let Ok(Some(series)) = ctx.db.series_by_id(id) else {
            return Task::none();
        };
        let title = series.title.clone();
        let wanted = Wanted::of(&series);
        let downloads = downloaded(&self.download_dir(), &title, series.kind());
        let progress = ctx.db.progress(id).unwrap_or_default();
        let view = SeriesView::new(series, progress, downloads);
        // A downloaded chapter opens now; the sources can follow.
        let now = match at {
            Some(n) => view
                .chapters()
                .iter()
                .position(|c| c.number == n)
                .map(|index| (index, view.page_in(n))),
            None => view.resume_downloaded(),
        }
        .filter(|_| read);
        let i = self.show(view);
        if now.is_none() {
            self.tabs[i].open_at = at;
            self.tabs[i].opening = read;
        }
        let mut tasks = vec![
            self.want_art(wanted),
            self.look_up(ctx, id, read && now.is_none(), title),
        ];
        if let Some((index, page)) = now {
            tasks.push(self.open_reader(index, page));
        }
        Task::batch(tasks)
    }

    /// Whether tab `tab` is shown and was reading when hon last closed.
    fn resumes(&self, tab: usize) -> bool {
        self.active == Some(tab) && self.tabs.get(tab).is_some_and(|t| t.resume)
    }

    /// Where a series' chapters are read from: downloaded ones from disk, the rest from its
    /// source. Says so when that isn't installed anymore.
    fn source_of(&self, view: &SeriesView) -> (Arc<dyn Source>, Option<String>) {
        let online = view
            .source
            .as_ref()
            .and_then(|id| self.sources.iter().find(|s| s.id() == *id).cloned());
        let gone = match (&view.source, &online) {
            (Some(id), None) => Some(format!("{} isn't installed anymore.", id.name())),
            _ => None,
        };
        (
            Arc::new(local::Downloads::new(&view.downloads, online)),
            gone,
        )
    }

    fn open_reader_in(&mut self, tab: usize, index: usize, page: u32) -> Task<Message> {
        let Some(t) = self.tabs.get(tab) else {
            return Task::none();
        };
        let (id, view) = (t.id, &t.series);
        // The list can change between a click and here.
        let Some(number) = view.chapters().get(index).map(|c| c.number) else {
            return Task::none();
        };
        let (source, gone) = self.source_of(view);
        if view.series.kind() == Kind::Novel {
            let read = view.progress.iter().filter(|(_, p)| p.read);
            let (reader, task) = TextReader::open(
                &self.rt,
                novel::Opening {
                    tab: id,
                    series: view.series.clone(),
                    source,
                    chapters: view.chapters().to_vec(),
                    index,
                    block: page,
                    progress: view.progress.get(&number).cloned(),
                    window: self.window_size(),
                    settings: self.prefs.text.clone(),
                    cover_color: self
                        .cover(Kind::Novel, &view.series.title)
                        .and_then(|c| c.color),
                    bookmarks: self.bookmarks(view.series.id).to_vec(),
                    read: read.map(|(n, _)| *n).collect(),
                },
            );
            self.tabs[tab].reader = Some(Reading::Text(Box::new(reader)));
            self.notes.extend(gone);
            self.save_tabs();
            return task.map(move |m| Message::Text(id, m));
        }
        let (reader, task) = Reader::open(
            &self.rt,
            Opening {
                series: view.series.clone(),
                source,
                chapters: view.chapters().to_vec(),
                index,
                page,
                window: self.window_size(),
                scale: self.scale,
                settings: self.reading_settings(view.series.id),
                cover_color: self
                    .cover(view.series.kind(), &view.series.title)
                    .and_then(|c| c.color),
                bookmarks: self.bookmarks(view.series.id).to_vec(),
                saved_pages: hon_core::download::series_dir(
                    &self.download_dir(),
                    &view.series.title,
                )
                .join(hon_core::download::SAVED_PAGES),
            },
        );
        self.tabs[tab].reader = Some(Reading::Pages(Box::new(reader)));
        self.notes.extend(gone);
        self.save_tabs();
        task.map(move |m| Message::Reader(id, m))
    }

    pub fn tab(&self) -> Option<&Tab> {
        self.active.and_then(|i| self.tabs.get(i))
    }

    fn tab_mut(&mut self) -> Option<&mut Tab> {
        self.active.and_then(|i| self.tabs.get_mut(i))
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active(&self) -> Option<usize> {
        self.active
    }

    /// The series shown, if any.
    pub fn series(&self) -> Option<&SeriesView> {
        self.tab().map(|t| &t.series)
    }

    /// The reader shown, when it's one of pictures.
    fn reader(&self) -> Option<&Reader> {
        self.tab()?.reader.as_ref()?.pages()
    }

    /// The reader shown, when it's one of text.
    pub fn text_reader(&self) -> Option<&TextReader> {
        self.tab()?.reader.as_ref()?.text()
    }

    /// Hands a novel's reader a message. How text looks is the same for every novel, so
    /// what's changed in one reaches the others open.
    fn read_text(&mut self, ctx: &Ctx, id: u64, msg: novel::Msg) -> Task<Message> {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else {
            return Task::none();
        };
        let reader = self.tabs[i].reader.as_mut();
        let Some(reader) = reader.and_then(Reading::text_mut) else {
            return Task::none();
        };
        let before = (reader.settings().clone(), reader.bookmarks().to_vec());
        let (task, note) = reader.update(msg, ctx, &self.rt);
        let restyled = *reader.settings() != before.0;
        let changed = restyled || reader.bookmarks() != before.1;
        self.notes.extend(note);
        if changed {
            self.save_settings(i);
        }
        let task = task.map(move |m| Message::Text(id, m));
        if !restyled {
            return task;
        }
        Task::batch([task, self.restyle(ctx, Some(id))])
    }

    /// Shows the novels open in every tab but `except` as the preferences say.
    fn restyle(&mut self, ctx: &Ctx, except: Option<u64>) -> Task<Message> {
        let mut tasks = Vec::new();
        for tab in self.tabs.iter_mut().filter(|t| Some(t.id) != except) {
            let id = tab.id;
            if let Some(reader) = tab.reader.as_mut().and_then(Reading::text_mut) {
                let set = novel::Msg::Set(Box::new(self.prefs.text.clone()));
                let (task, _) = reader.update(set, ctx, &self.rt);
                tasks.push(task.map(move |m| Message::Text(id, m)));
            }
        }
        Task::batch(tasks)
    }

    /// The tab series `id` is open in.
    fn tab_of(&self, id: i64) -> Option<usize> {
        self.tabs.iter().position(|t| t.series.series.id == id)
    }

    /// Shows `view`: in a new tab, or the tab its series is open in already, which takes it
    /// when it has no chapters from a source. Without tabs it takes the place of what was open.
    fn show(&mut self, view: SeriesView) -> usize {
        if self.prefs.tabs
            && let Some(i) = self.tab_of(view.series.id)
        {
            let old = &mut self.tabs[i].series;
            if old.group.is_none() && view.group.is_some() {
                let (link, folds) = (old.link.take(), std::mem::take(&mut old.folds));
                *old = SeriesView {
                    link,
                    folds,
                    ..view
                };
            }
            self.active = Some(i);
            self.save_tabs();
            return i;
        }
        if self.prefs.tabs {
            self.drop_browsing(None);
        } else {
            self.tabs.clear();
        }
        self.next_tab += 1;
        self.tabs.push(Tab {
            id: self.next_tab,
            series: view,
            reader: None,
            more: false,
            resume: false,
            open_at: None,
            opening: false,
        });
        let i = self.tabs.len() - 1;
        self.active = Some(i);
        self.save_tabs();
        i
    }

    /// Goes to the library screens, closing the series page open; reading tabs stay.
    fn leave(&mut self) {
        if self.prefs.tabs {
            self.drop_browsing(None);
        } else {
            self.tabs.clear();
        }
        self.active = None;
        self.save_tabs();
    }

    /// Closes the series pages open without reading, but the one at `keep`: tabs are for
    /// reading, and only one series page is open at a time.
    fn drop_browsing(&mut self, keep: Option<usize>) {
        let keep = keep.and_then(|i| self.tabs.get(i)).map(|t| t.id);
        let active = self.tab().map(|t| t.id);
        self.tabs.retain(|t| t.reading() || Some(t.id) == keep);
        self.active = active.and_then(|id| self.tabs.iter().position(|t| t.id == id));
    }

    /// The tabs the strip shows, by index into `tabs`.
    pub fn reading_tabs(&self) -> Vec<usize> {
        (0..self.tabs.len())
            .filter(|&i| self.tabs[i].reading())
            .collect()
    }

    fn select_tab(&mut self, to: Option<usize>) -> Task<Message> {
        let to = to.filter(|&i| i < self.tabs.len());
        if self.active == to {
            return Task::none();
        }
        // Leaving a series page closes it; the tab gone to stays.
        let to_id = to.map(|i| self.tabs[i].id);
        self.drop_browsing(to);
        let to = to_id.and_then(|id| self.tabs.iter().position(|t| t.id == id));
        self.active = to;
        self.save_tabs();
        let Some(i) = to else {
            return self.refresh_library();
        };
        let tab = &self.tabs[i];
        let (kind, title) = (tab.series.series.kind(), tab.series.series.title.clone());
        // A tab restored from last time opens its reader once its chapters are known.
        let resume = tab.resume && tab.series.group.is_some();
        let mut tasks = vec![self.want_banner(kind, &title)];
        if resume {
            tasks.push(self.continue_in(i));
        }
        Task::batch(tasks)
    }

    fn close_tab(&mut self, i: usize) -> Task<Message> {
        if i >= self.tabs.len() {
            return Task::none();
        }
        self.tabs.remove(i);
        self.active = match self.active {
            Some(a) if a == i => match self.tabs.len() {
                0 => None,
                n => Some(i.min(n - 1)),
            },
            Some(a) if a > i => Some(a - 1),
            other => other,
        };
        self.save_tabs();
        self.refresh_library()
    }

    /// Remembers the open tabs, to open them again next time.
    fn save_tabs(&mut self) {
        let reading = self.reading_tabs();
        let open: Vec<OpenTab> = reading
            .iter()
            .map(|&i| OpenTab {
                series: self.tabs[i].series.series.id,
                reading: true,
            })
            .collect();
        let active = self
            .active
            .and_then(|a| reading.iter().position(|&i| i == a));
        if open == self.prefs.open_tabs && active == self.prefs.active_tab {
            return;
        }
        self.prefs.open_tabs = open;
        self.prefs.active_tab = active;
        self.save_prefs();
    }

    /// Where each series' chapters are kept between runs, for [`saved_chapters`].
    fn chapters_dir(&self) -> Option<PathBuf> {
        self.data_dir().map(|d| d.join("chapters"))
    }

    fn save_chapters(&self, series: i64, group: &TitleGroup) {
        if let Some(dir) = self.chapters_dir() {
            self.rt
                .spawn(saved_chapters::save(dir, series, group.clone()));
        }
    }

    /// Gives tab `i`'s reader the chapters out since the list it opened with.
    fn take_more_chapters(&mut self, i: usize) {
        let tab = &mut self.tabs[i];
        let chapters = tab.series.chapters();
        if let Some(reader) = &mut tab.reader {
            reader.more_chapters(chapters);
        }
    }

    /// Opens the tabs saved last time. Only the shown one reads at once; the others open
    /// their reader when shown.
    fn restore_tabs(&mut self, ctx: &Ctx) -> Task<Message> {
        if !self.prefs.tabs {
            return Task::none();
        }
        let saved = std::mem::take(&mut self.prefs.open_tabs);
        let active = self.prefs.active_tab;
        let mut tasks = Vec::new();
        for (i, open) in saved.iter().enumerate() {
            let Ok(Some(series)) = ctx.db.series_by_id(open.series) else {
                continue;
            };
            let title = series.title.clone();
            let progress = ctx.db.progress(series.id).unwrap_or_default();
            let wanted = Wanted::of(&series);
            let downloads = downloaded(&self.download_dir(), &title, series.kind());
            self.next_tab += 1;
            self.tabs.push(Tab {
                id: self.next_tab,
                series: SeriesView::new(series, progress, downloads),
                reader: None,
                more: false,
                resume: open.reading,
                open_at: None,
                opening: false,
            });
            if active == Some(i) {
                self.active = Some(self.tabs.len() - 1);
            }
            tasks.push(self.want_covers(vec![wanted]));
            let mut wait = None;
            if open.reading
                && let Some(dir) = self.chapters_dir()
                && saved_chapters::exists(&dir, open.series)
            {
                let series = open.series;
                let job = self.rt.spawn(saved_chapters::load(dir, series));
                tasks.push(Task::perform(job, move |group| match group {
                    Ok(Some(group)) => Message::Remembered(series, Box::new(group)),
                    _ => Message::Ignore,
                }));
                // The reader asks the same source for its pages, and sources take requests
                // a few a second: going first, they come about 0.3 s sooner.
                wait = Some(LOOK_UP_AFTER);
            }
            tasks.push(self.look_up_after(ctx, open.series, title, wait));
        }
        self.save_tabs();
        Task::batch(tasks)
    }

    /// Closes the reader in the tab shown, back to its chapters.
    fn close_reader(&mut self, ctx: &Ctx) {
        let Some(tab) = self.tab_mut() else {
            return;
        };
        let Some(reader) = tab.reader.take() else {
            return;
        };
        let closed = Ahead::Reader(tab.series.series.id, reader.chapter().number);
        self.ahead.push(closed);
        // Back to its chapters: a series page now, so no longer a tab.
        if self.prefs.tabs {
            self.drop_browsing(self.active);
        }
        let Some(tab) = self.tab_mut() else {
            return;
        };
        let view = &mut tab.series;
        match ctx.db.progress(view.series.id) {
            Ok(progress) => view.progress = progress,
            Err(e) => self.notes.push(format!("{e:#}")),
        }
        self.save_tabs();
    }

    fn back(&mut self) -> Task<Message> {
        if std::mem::take(&mut self.help) {
            return Task::none();
        }
        if let Some(tab) = self.tab_mut() {
            let id = tab.id;
            if tab.reader.is_none() && (tab.opening || tab.resume) {
                tab.opening = false;
                tab.resume = false;
                return Task::none();
            }
            if let Some(task) = tab.reader.as_mut().and_then(|r| r.escape(id)) {
                return task;
            }
            if tab.reader.is_some() {
                // Full screen however it was entered (F, the window's button, the window
                // manager) is left first; the next Esc closes the reader.
                return window::mode().map(Message::ReaderEscape);
            }
        }
        if let Some(i) = self.active {
            // Not reading, or it'd have stopped above: a series page, which leaving closes.
            let tab = self.tabs.remove(i);
            self.active = None;
            self.leave();
            self.ahead.push(Ahead::Series(Box::new(tab.series)));
            return self.refresh_library();
        }
        if self.screen != Screen::Home {
            let mut ahead = std::mem::take(&mut self.ahead);
            ahead.push(Ahead::Screen(self.screen));
            let task = self.update(Message::Nav(Screen::Home));
            self.ahead = ahead;
            return task;
        }
        Task::none()
    }

    /// What Esc does, without a key: the welcome's step back, "Not now" to the AniList
    /// question, then Back.
    fn mouse_back(&mut self) -> Task<Message> {
        if self.welcome.is_some() {
            return self.update(Message::Welcome(welcome::Msg::Back));
        }
        let escape = Key::Named(Named::Escape);
        if let Some(task) = self.category_key(&escape) {
            return task;
        }
        if let Some(task) = self.picking_key(&escape) {
            return task;
        }
        self.back()
    }

    /// Goes again where Back last left, while nothing else was gone to since.
    fn forward(&mut self, ctx: &Ctx) -> Task<Message> {
        if self.welcome.is_some() || self.help || self.categories.popup.is_some() {
            return Task::none();
        }
        let Some(next) = self.ahead.pop() else {
            return Task::none();
        };
        // Going there clears what's ahead, as going anywhere does; the rest stays ahead.
        let rest = std::mem::take(&mut self.ahead);
        let task = match next {
            Ahead::Screen(screen) => self.update(Message::Nav(screen)),
            Ahead::Series(mut view) => {
                match ctx.db.progress(view.series.id) {
                    Ok(progress) => view.progress = progress,
                    Err(e) => self.notes.push(format!("{e:#}")),
                }
                let (kind, title) = (view.series.kind(), view.series.title.clone());
                self.show(*view);
                self.want_banner(kind, &title)
            }
            Ahead::Reader(id, n) => {
                let at = self
                    .tab()
                    .filter(|t| t.series.series.id == id && t.reader.is_none());
                let Some(view) = at.map(|t| &t.series) else {
                    return Task::none();
                };
                let Some(index) = view.chapters().iter().position(|c| c.number == n) else {
                    return Task::none();
                };
                let page = view.progress.get(&n).and_then(|p| p.last_page);
                self.update(Message::Read(index, page.unwrap_or(0)))
            }
        };
        self.ahead = rest;
        task
    }

    /// Keys while the AniList popup is open: ← → move between the matches, Enter picks one,
    /// Esc closes it. The reader behind gets none of them.
    fn picking_key(&mut self, key: &Key) -> Option<Task<Message>> {
        let i = self.active?;
        let p = self.tabs[i].series.linking.as_mut()?;
        let series = p.series;
        let last = p.found().len().saturating_sub(1);
        match key.as_ref() {
            Key::Named(Named::ArrowLeft) => p.selected = p.selected.saturating_sub(1),
            Key::Named(Named::ArrowRight) => p.selected = (p.selected + 1).min(last),
            Key::Named(Named::Enter) => {
                if let Some(m) = p.found().get(p.selected).cloned() {
                    return Some(self.update(Message::Link(series, LinkChoice::Link(m))));
                }
            }
            Key::Named(Named::Escape) => return Some(self.update(Message::LinkLater(series))),
            _ => {}
        }
        Some(Task::none())
    }

    fn key(&mut self, event: keyboard::Event) -> Task<Message> {
        let holding = self
            .reader()
            .is_some_and(|r| r.settings().magnifier == Magnifier::Hold);
        if let keyboard::Event::KeyReleased { key, .. } = &event
            && holding
            && key.as_ref() == Key::Character("g")
            && let Some(id) = self.tab().map(|t| t.id)
        {
            return self.update(Message::Reader(id, reader::Msg::Magnify(false)));
        }
        let keyboard::Event::KeyPressed { key, modifiers, .. } = event else {
            return Task::none();
        };
        if self.welcome.is_some() {
            return match key.as_ref() {
                Key::Named(Named::Enter) if self.welcome_step() != Some(welcome::Step::Done) => {
                    self.update(Message::Welcome(welcome::Msg::Next))
                }
                Key::Named(Named::Escape) => self.update(Message::Welcome(welcome::Msg::Back)),
                _ => Task::none(),
            };
        }
        if let Some(task) = self.category_key(&key) {
            return task;
        }
        if let Some(task) = self.picking_key(&key) {
            return task;
        }
        if let Key::Named(Named::Escape) = key.as_ref() {
            return self.back();
        }
        if key.as_ref() == Key::Character("?") {
            return self.update(Message::Help);
        }
        if let Some(task) = self.tab_key(&key, modifiers) {
            return task;
        }
        let id = self.tab().map_or(0, |t| t.id);
        if let Some(reader) = self.text_reader() {
            return match reader.key(&key, modifiers) {
                Some(msg) => self.update(Message::Text(id, msg)),
                None => Task::none(),
            };
        }
        let Some(reader) = self.reader() else {
            if key.as_ref() == Key::Character("/") {
                return self.update(Message::Nav(Screen::Discover));
            }
            return Task::none();
        };
        enum Do {
            Scroll(f32),
            Send(reader::Msg),
        }
        use reader::{Msg as R, Setting};
        let pages = reader.mode() == Mode::Pages;
        let settings = reader.settings();
        // Turning towards the left goes forward when reading right to left.
        let left = if reader.right_to_left() { 1 } else { -1 };
        let screen = reader.viewport_height() * 0.85;
        let step = |forward: bool, distance: f32| {
            let sign = if forward { 1 } else { -1 };
            if pages {
                Do::Send(R::Turn(sign))
            } else {
                Do::Scroll(sign as f32 * distance)
            }
        };
        let set = |setting| Some(Do::Send(R::Set(setting)));
        let action = match key.as_ref() {
            Key::Named(Named::Space) => Some(step(!modifiers.shift(), screen)),
            Key::Named(Named::PageDown) => Some(step(true, screen)),
            Key::Named(Named::PageUp) => Some(step(false, screen)),
            Key::Named(Named::ArrowDown) | Key::Character("j") => Some(step(true, 120.0)),
            Key::Named(Named::ArrowUp) | Key::Character("k") => Some(step(false, 120.0)),
            Key::Named(Named::ArrowLeft) if pages => Some(Do::Send(R::Turn(left))),
            Key::Named(Named::ArrowRight) if pages => Some(Do::Send(R::Turn(-left))),
            Key::Named(Named::ArrowRight) | Key::Character("n" | "l") => {
                reader.next().map(|i| Do::Send(R::Chapter(i)))
            }
            Key::Named(Named::ArrowLeft) | Key::Character("p" | "h") => {
                reader.previous().map(|i| Do::Send(R::Chapter(i)))
            }
            Key::Named(Named::Home) => Some(Do::Send(R::Seek(0))),
            Key::Named(Named::End) => Some(Do::Send(R::Seek(u16::MAX))),
            Key::Named(Named::Tab) => Some(Do::Send(R::ToggleBars)),
            Key::Named(Named::F11) | Key::Character("f") => Some(Do::Send(R::ToggleFullscreen)),
            Key::Character("+" | "=") => set(Setting::Zoom(settings.zoom * 1.1)),
            Key::Character("-") => set(Setting::Zoom(settings.zoom / 1.1)),
            Key::Character("t") => set(Setting::Thumbnails(!settings.thumbnails)),
            Key::Character("d") => set(Setting::TwoPages(!settings.two_pages)),
            Key::Character("m") => {
                set(Setting::Mode(if pages { Mode::Strip } else { Mode::Pages }))
            }
            Key::Character("]") => set(Setting::Speed(settings.scroll_speed * 1.25)),
            Key::Character("[") => set(Setting::Speed(settings.scroll_speed / 1.25)),
            Key::Character("b") => Some(Do::Send(R::ToggleBookmark)),
            Key::Character("g") if holding => Some(Do::Send(R::Magnify(true))),
            Key::Character("g") => Some(Do::Send(R::ToggleMagnifier)),
            Key::Character("z") => Some(Do::Send(R::ToggleZoom)),
            Key::Character("r") => Some(Do::Send(R::Rotate)),
            Key::Character("s") => Some(Do::Send(R::SavePage)),
            Key::Character("a") => Some(Do::Send(R::ToggleAutoScroll)),
            Key::Character("o") => Some(Do::Send(R::TogglePanel)),
            _ => None,
        };
        match action {
            Some(Do::Send(msg)) => self.update(Message::Reader(id, msg)),
            Some(Do::Scroll(dy)) => reader.scroll_by(dy).map(move |m| Message::Reader(id, m)),
            None => Task::none(),
        }
    }

    /// ⌘W (Ctrl+W) closes the tab, ⌘1 to ⌘9 show one (1 is the library), and Ctrl+Tab
    /// goes to the next one.
    fn tab_key(&mut self, key: &Key, modifiers: keyboard::Modifiers) -> Option<Task<Message>> {
        if !self.prefs.tabs {
            return None;
        }
        if let Key::Named(Named::Tab) = key.as_ref()
            && modifiers.control()
        {
            // The library, then each reading tab, round again.
            let reading = self.reading_tabs();
            let count = reading.len() + 1;
            let at = self
                .active
                .and_then(|a| reading.iter().position(|&i| i == a))
                .map_or(0, |n| n + 1);
            let to = if modifiers.shift() {
                (at + count - 1) % count
            } else {
                (at + 1) % count
            };
            let to = to.checked_sub(1).map(|n| reading[n]);
            return Some(self.select_tab(to));
        }
        if !modifiers.command() {
            return None;
        }
        match key.as_ref() {
            Key::Character("w") => {
                let i = self.active?;
                Some(self.close_tab(i))
            }
            Key::Character(digit) => {
                let n: usize = digit.parse().ok().filter(|n| (1..=9).contains(n))?;
                let to = match n.checked_sub(2) {
                    Some(n) => Some(*self.reading_tabs().get(n)?),
                    None => None,
                };
                Some(self.select_tab(to))
            }
            _ => None,
        }
    }

    fn view(&self, shell: &views::shell::Shell) -> AnyElement {
        use gpui::prelude::FluentBuilder;
        use gpui::{IntoElement, ParentElement, Styled, div};
        use views::shell::{help, with_notes};
        let ctx = match &self.ctx {
            Ok(ctx) => ctx,
            Err(e) => return views::failed_to_start(e),
        };
        if let Some(w) = &self.welcome {
            return with_notes(welcome::view(self, w), &self.notes);
        }
        let reading = self.tab().and_then(|t| Some((t.id, t.reader.as_ref()?)));
        let opening = self
            .tab()
            .filter(|t| t.reader.is_none() && (t.opening || t.resume) && t.series.failed.is_none());
        let screen = if let Some(tab) = opening {
            views::opening(self, tab)
        } else if let Some((id, reader)) = reading {
            let view = reader.view(id);
            if theme::glass() {
                theme::page()
                    .on(div())
                    .size_full()
                    .child(view)
                    .into_any_element()
            } else {
                view
            }
        } else {
            let main = if let Some(view) = self.series() {
                views::series(self, view)
            } else if self.plugin_sources().is_empty()
                && self.shelf_local.is_empty()
                && !matches!(self.screen, Screen::Settings | Screen::Sources)
            {
                views::no_sources()
            } else {
                match self.screen {
                    Screen::Home => views::home(self),
                    Screen::Library(shelf) => views::library(self, shelf),
                    Screen::Updates => views::updates(self),
                    Screen::History => views::history(self),
                    Screen::Downloads => views::downloads(self),
                    Screen::Discover => views::discover(self),
                    Screen::Sources => match &self.sources_page {
                        Some(page) => views::common::scroll_page("page:sources", page.view()),
                        None => views::no_sources(),
                    },
                    Screen::Settings => views::settings(self, ctx),
                }
            };
            shell.frame(main)
        };
        // While tabs are open, the screen stays the column's second child with the strip
        // hidden too, as it did under iced.
        let screen = if self.prefs.tabs && self.tabs.iter().any(Tab::reading) {
            div()
                .size_full()
                .flex()
                .flex_col()
                .when(self.tab_strip_shown(), |d| d.child(shell.strip()))
                .child(div().flex_1().min_h_0().w_full().child(screen))
                .into_any_element()
        } else {
            screen
        };
        let screen = match self
            .tab()
            .and_then(|t| Some((t.series.linking.as_ref()?, &t.series)))
        {
            Some((picking, view)) => views::link_popup(screen, picking, view),
            None => screen,
        };
        let screen = match &self.categories.popup {
            Some(popup) => views::category_popup(self, screen, popup),
            None => screen,
        };
        let screen = if self.help {
            help(screen, self.text_reader().is_some())
        } else {
            screen
        };
        with_notes(screen, &self.notes)
    }

    /// Tabs are on and open, and no reader wants the whole window.
    pub fn tab_strip_shown(&self) -> bool {
        self.prefs.tabs
            && self.tabs.iter().any(Tab::reading)
            && !self
                .tab()
                .and_then(|t| t.reader.as_ref())
                .is_some_and(Reading::immersive)
    }

    /// The open series' description is unfolded.
    pub fn more(&self) -> bool {
        self.tab().is_some_and(|t| t.more)
    }

    pub fn library_entries(&self) -> &[LibraryEntry] {
        &self.library
    }

    #[cfg(test)]
    pub fn saved_series(&self) -> &[Series] {
        &self.saved
    }

    /// How the chapters of the series shown are sorted.
    pub fn newest_first(&self) -> bool {
        match self.series().map(|v| v.series.kind()) {
            Some(Kind::Novel) => self.novels_newest_first,
            _ => self.newest_first,
        }
    }

    pub fn data_dir(&self) -> Option<&std::path::Path> {
        self.settings_store.as_ref().and_then(|s| s.path().parent())
    }
}

/// A series whose cover or names are wanted, with its library id if it has one.
struct Wanted {
    kind: Kind,
    title: String,
    id: Option<i64>,
}

impl Wanted {
    fn of(series: &Series) -> Wanted {
        Wanted {
            kind: series.kind(),
            title: series.title.clone(),
            id: Some(series.id),
        }
    }
}

/// The library id of a series in the library folders, once it has one.
fn found_id(ctx: &Ctx, series: &OnDisk) -> Option<i64> {
    let found = ctx.db.find_series_of(series.kind(), &series.keys());
    found.ok().flatten()
}

/// The AniList entry the series is linked to, when logged in.
fn linked_anilist(ctx: &Ctx, series: i64) -> Option<i64> {
    let account = ctx.tracking.as_ref()?.account();
    let link = ctx
        .db
        .link(series, hon_core::track::ANILIST, &account)
        .ok()??;
    link.remote_id
}

/// What a sync with the AniList list did.
fn synced_note(joined: usize, sent: usize) -> String {
    let series = |n: usize| {
        if n == 1 {
            "1 series".to_string()
        } else {
            format!("{n} series")
        }
    };
    match (joined, sent) {
        (0, 0) => "Your library and your AniList list are in step.".into(),
        (j, 0) => format!("{} from your AniList list joined the library.", series(j)),
        (0, s) => format!("{} from your library went on your AniList list.", series(s)),
        (j, s) => format!(
            "{} from your AniList list joined the library, and {} went on the list.",
            series(j),
            series(s)
        ),
    }
}

fn not_found(title: &str, outcome: &SearchOutcome) -> String {
    let mut msg = format!("None of your sources has \"{title}\" right now.");
    if !outcome.failures.is_empty() {
        let names: Vec<&str> = outcome.failures.iter().map(|(s, _)| s.name()).collect();
        msg += &format!(" {} didn't answer.", names.join(", "));
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    /// gpui runs the quit hook as it shuts down, wherever `run` returns or not.
    #[test]
    fn quitting_removes_the_port_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("gui.instance");
        let listening = instance::Listening::fake(file.clone(), "token");
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let text = Arc::new(gpui::NoopTextSystem::new());
        let mut cx = gpui::HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
        cx.update(|cx| {
            cx.on_app_quit(on_quit(None, Some(listening), rt.handle().clone()))
                .detach()
        });
        assert!(file.exists());
        cx.update(|cx| cx.shutdown());
        assert!(!file.exists(), "the port file went with the app");
    }
    use hon_core::model::MangaRef;
    use hon_core::model::test_ids::{alpha, beta};
    use hon_core::search::SourceSummary;

    fn chapter(source: SourceId, n: &str) -> ChapterRef {
        ChapterRef {
            source,
            id: n.into(),
            number: ChapterNo::parse(n).unwrap(),
            title: None,
            published: None,
        }
    }

    fn summary(source: SourceId, chapters: &[&str]) -> SourceSummary {
        let chapters: Vec<ChapterRef> = chapters
            .iter()
            .map(|n| chapter(source.clone(), n))
            .collect();
        SourceSummary {
            manga: MangaRef {
                source,
                id: "m".into(),
                title: "Title".into(),
                alt_titles: Vec::new(),
                url: String::new(),
            },
            latest: chapters.iter().map(|c| c.number).max(),
            gaps: Vec::new(),
            updated: None,
            chapters,
        }
    }

    fn group(keys: &[&str]) -> TitleGroup {
        TitleGroup {
            kind: Kind::Manga,
            keys: keys.iter().map(|k| k.to_string()).collect(),
            title: "Title".into(),
            sources: vec![
                summary(alpha(), &["1", "2", "3"]),
                summary(beta(), &["1", "2"]),
            ],
            unavailable: Vec::new(),
        }
    }

    #[test]
    fn launch_takes_a_title_and_read() {
        let args = |a: &[&str]| Launch::parse(a.iter().map(|s| s.to_string()));
        assert_eq!(args(&[]), Launch::default());
        assert!(args(&[]).is_empty());
        let launch = args(&["solo", "--read", "leveling", "--chapter", "12.5"]);
        assert_eq!(launch.query, "solo leveling");
        assert!(launch.read);
        assert_eq!(launch.chapter.as_deref(), Some("12.5"));
        assert!(launch.paths.is_empty());
    }

    #[test]
    fn launch_takes_a_path_made_absolute_and_a_page() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("My Comic 01.cbz");
        std::fs::write(&file, b"x").unwrap();
        let args = |a: &[&str]| Launch::parse(a.iter().map(|s| s.to_string()));
        let launch = args(&[file.to_str().unwrap(), "--page", "5"]);
        assert_eq!(launch.paths, std::slice::from_ref(&file));
        assert_eq!(launch.page, Some(4), "counted from 0");
        assert!(launch.query.is_empty());
        // Unquoted, a path with spaces arrives as words.
        let words: Vec<&str> = file.to_str().unwrap().split(' ').collect();
        assert_eq!(args(&words).paths, std::slice::from_ref(&file));
        // A file manager hands over several files at once.
        let other = dir.path().join("Other.cbr");
        std::fs::write(&other, b"x").unwrap();
        let both = args(&[file.to_str().unwrap(), other.to_str().unwrap()]);
        assert_eq!(both.paths, [file.clone(), other]);
        assert!(both.query.is_empty());
        assert_eq!(args(&["missing.cbz"]).query, "missing.cbz");
        let title = file.to_str().unwrap();
        assert_eq!(args(&["--read", title]).query, title, "a title, not a path");
    }

    #[test]
    fn a_new_series_opens_on_the_best_source_at_chapter_one() {
        let db = Db::open_in_memory().unwrap();
        let view = open_series(&db, group(&["title"]), Path::new("/nowhere")).unwrap();
        assert_eq!(view.source, Some(alpha()));
        assert_eq!(view.resume(), Some((0, 0)));
        assert_eq!(view.read_count(), 0);
    }

    #[test]
    fn a_series_reopens_on_the_source_and_page_it_was_left_at() {
        let db = Db::open_in_memory().unwrap();
        let series = db.series(&["title".into()], "Title").unwrap();
        let two = ChapterNo::parse("2").unwrap();
        db.set_read(series.id, ChapterNo::parse("1").unwrap(), true)
            .unwrap();
        db.save_page(series.id, two, &beta(), 7, 20).unwrap();
        let view = open_series(&db, group(&["title"]), Path::new("/nowhere")).unwrap();
        assert_eq!(view.source, Some(beta()));
        assert_eq!(view.resume(), Some((1, 7)));
        assert_eq!(view.read_count(), 1);
    }

    #[test]
    fn opening_a_series_remembers_where_it_was_found() {
        let db = Db::open_in_memory().unwrap();
        let view = open_series(&db, group(&["title"]), Path::new("/nowhere")).unwrap();
        let found: Vec<String> = db
            .series_sources(view.series.id)
            .unwrap()
            .into_iter()
            .map(|e| e.source)
            .collect();
        assert_eq!(found, ["alpha", "beta"]);
    }

    #[test]
    fn downloaded_chapters_join_the_list_and_resume_before_the_sources_answer() {
        use hon_core::download::{Format, chapter_path, test_images, write_chapter};
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open_in_memory().unwrap();
        let series = db.series(&["title".into()], "Title").unwrap();
        for n in ["2", "7"] {
            let path = chapter_path(
                dir.path(),
                "Title",
                ChapterNo::parse(n).unwrap(),
                Format::Cbz,
            );
            write_chapter(
                &[test_images::jpeg_rgb()],
                Format::Cbz,
                &path,
                &hon_core::comicinfo::NOTHING,
            )
            .unwrap();
        }
        let seven = ChapterNo::parse("7").unwrap();
        db.save_page(series.id, seven, &beta(), 4, 20).unwrap();
        let downloads = downloaded(dir.path(), "Title", Kind::Manga);
        let mut view = SeriesView::new(series.clone(), db.progress(series.id).unwrap(), downloads);

        // Before any source answers: only the downloads, and reading picks up in 7.
        let numbers = |v: &SeriesView| -> Vec<String> {
            v.chapters().iter().map(|c| c.number.to_string()).collect()
        };
        assert_eq!(numbers(&view), ["2", "7"]);
        assert_eq!(view.resume_downloaded(), Some((1, 4)));

        // With a source: its chapters, plus the downloaded ones it doesn't have.
        view.set_group(group(&["title"]));
        assert_eq!(view.source, Some(beta()), "where progress was saved");
        assert_eq!(numbers(&view), ["1", "2", "7"]);
        assert_eq!(view.chapters()[2].source, local::id());
        view.set_source(alpha());
        assert_eq!(numbers(&view), ["1", "2", "3", "7"]);

        // A page saved while reading the download without a source still resumes.
        db.save_page(series.id, seven, &local::id(), 6, 9).unwrap();
        view.progress = db.progress(series.id).unwrap();
        assert_eq!(view.resume(), Some((3, 6)));

        // A chapter that isn't downloaded waits for the sources.
        db.save_page(series.id, ChapterNo::parse("3").unwrap(), &alpha(), 1, 9)
            .unwrap();
        let progress = db.progress(series.id).unwrap();
        let later = SeriesView::new(series, progress, Vec::new());
        assert_eq!(later.resume_downloaded(), None);
    }

    #[test]
    fn a_library_series_is_found_among_results_by_any_of_its_titles() {
        let db = Db::open_in_memory().unwrap();
        let id = db
            .series(&["old title".into(), "title".into()], "Old Title")
            .unwrap()
            .id;
        let outcome = SearchOutcome {
            groups: vec![group(&["something else"]), group(&["new title", "title"])],
            failures: Vec::new(),
        };
        let found = find_group(&db, id, &outcome).unwrap().unwrap();
        assert_eq!(found.keys[0], "new title");
        let none = SearchOutcome {
            groups: vec![group(&["something else"])],
            failures: vec![(beta(), "timed out".into())],
        };
        assert!(find_group(&db, id, &none).unwrap().is_none());
        assert!(not_found("Old Title", &none).contains("Beta didn't answer"));
    }

    fn press(key: Named) -> keyboard::Event {
        keyboard::Event::KeyPressed {
            key: Key::Named(key),
            modifiers: keyboard::Modifiers::default(),
        }
    }

    /// hon open on the files in `home`.
    fn open_at(home: &Path) -> crate::snapshots::Harness {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let started = {
            let _inside = rt.enter();
            start_in(Paths::under(home)).unwrap()
        };
        let mut h = crate::snapshots::Harness::from(started, rt);
        h.app.welcome = None;
        h.send(Message::Nav(Screen::Settings));
        h.send(Message::SettingsPane(views::Pane::Backup));
        h
    }

    fn in_library(home: &Path, title: &str) -> i64 {
        let db = Db::open(&Paths::under(home).db_file).unwrap();
        let id = db.series(&[title.to_lowercase()], title).unwrap().id;
        db.add_to_library(id).unwrap();
        id
    }

    #[test]
    fn a_restore_in_the_window_starts_over_with_the_backup() {
        use crate::backup::Msg;
        use crate::settings::Bookmark;
        let mark = |page| Bookmark {
            chapter: "1".into(),
            page,
        };
        let (old, new) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let theirs = in_library(old.path(), "Theirs");
        let file_under = |home: &Path, series: i64, name: &str| {
            let db = Db::open(&Paths::under(home).db_file).unwrap();
            let category = db.create_category(name).unwrap().id;
            db.set_series_categories(series, &[category]).unwrap();
        };
        file_under(old.path(), theirs, "Weekly");
        let prefs = Prefs {
            covers: false,
            sort: Sort::Title,
            bookmarks: [(theirs, vec![mark(4)])].into(),
            ..Prefs::default()
        };
        settings::Store::new(old.path()).save(&prefs).unwrap();
        let file = old.path().join("backup.zip");
        let mut h = open_at(old.path());
        h.send(Message::Backup(Msg::SaveTo(Some(file.clone()))));
        drop(h);
        let mut contents = hon_core::backup::read(&file).unwrap();
        contents.library.repos.push(hon_core::backup::SavedRepo {
            name: "repo".into(),
            location: "https://repo.invalid/index.json".into(),
            pubkey: "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3".into(),
            sources: vec!["alpha".into()],
            settings: None,
        });
        let bytes = hon_core::backup::encode(&contents).unwrap();
        hon_core::backup::write(&file, &bytes, true).unwrap();

        let mine = in_library(new.path(), "Mine");
        in_library(new.path(), "Mine too");
        file_under(new.path(), mine, "Done");
        let prefs = Prefs {
            covers: false,
            bookmarks: [(mine, vec![mark(2)])].into(),
            open_tabs: vec![OpenTab {
                series: mine,
                reading: true,
            }],
            ..Prefs::default()
        };
        settings::Store::new(new.path()).save(&prefs).unwrap();
        let mut h = open_at(new.path());
        assert_eq!(h.app.tabs.len(), 1);
        let titles = |h: &crate::snapshots::Harness| {
            let mut titles: Vec<String> = h.app.saved.iter().map(|s| s.title.clone()).collect();
            titles.sort();
            titles
        };
        h.send(Message::Backup(Msg::Chosen(Some(file.clone()))));
        assert_eq!(titles(&h), ["Mine", "Mine too"], "choosing changes nothing");
        let asked = h.app.backup.ready().unwrap();
        assert_eq!(asked.plan.repos.len(), 1, "it asks about the repo");

        // Not while another hon has the library open, or a chapter is downloading.
        let other = InUse::mark(&Paths::under(new.path())).unwrap();
        h.send(Message::Backup(Msg::Restore));
        assert_eq!(titles(&h), ["Mine", "Mine too"]);
        drop(other);
        h.app.checking = Some(Checking {
            done: 0,
            total: 1,
            found: 0,
        });
        h.send(Message::Backup(Msg::Restore));
        assert_eq!(titles(&h), ["Mine", "Mine too"]);
        h.app.checking = None;

        assert!(h.app.backup.ready().is_some(), "it can be tried again");
        let (tab, generation) = (h.app.next_tab, h.app.generation);
        let updated = new_version::State::Installed(
            new_version::Release::fake("9.9.9", true),
            "/nowhere/hon-gui".into(),
        );
        h.app.new_version = updated.clone();
        h.send(Message::Backup(Msg::Restore));
        assert_eq!(h.app.new_version, updated, "the update still waits");
        assert_eq!(titles(&h), ["Mine", "Mine too", "Theirs"]);
        let categories = |h: &crate::snapshots::Harness| {
            let all = h.app.categories.all.iter();
            (
                all.map(|c| c.name.clone()).collect::<Vec<_>>(),
                h.app.categories.of.len(),
            )
        };
        assert_eq!(categories(&h), (vec!["Done".into(), "Weekly".into()], 2));
        assert_eq!(h.app.prefs.bookmarks.len(), 2);
        assert_eq!(h.app.prefs.sort, Prefs::default().sort, "settings stay");
        assert_eq!(h.app.screen, Screen::Settings);
        let left_out = "Left out: the source repo https://repo.invalid/index.json.";
        assert!(h.app.backup.details().contains(&left_out.to_string()));
        let ctx = h.app.ctx.as_ref().unwrap();
        assert!(ctx.db.plugin_repos().unwrap().is_empty(), "not agreed to");
        assert!(h.app.tabs[0].id > tab, "an answer to the old tab misses it");
        assert!(h.app.generation > generation);

        h.send(Message::Backup(Msg::Chosen(Some(file))));
        h.send(Message::Backup(Msg::Replace(true)));
        h.send(Message::Backup(Msg::Restore));
        assert_eq!(titles(&h), ["Theirs"]);
        assert_eq!(categories(&h), (vec!["Weekly".into()], 1));
        assert!(h.app.tabs.is_empty());
        let id = h.app.saved[0].id;
        let restored = Prefs {
            covers: false,
            sort: Sort::Title,
            bookmarks: [(id, vec![mark(4)])].into(),
            ..Prefs::default()
        };
        assert_eq!(h.app.prefs, restored);
        // What hon saves next keeps what was restored.
        h.send(Message::Pref(Pref::Tabs(false)));
        let saved = settings::Store::new(new.path()).load();
        assert_eq!(saved.bookmarks, restored.bookmarks);
        assert_eq!(saved.sort, Sort::Title);
        // And hon still keeps other restores out.
        let mut command = InUse::unmarked(&Paths::under(new.path())).unwrap();
        assert!(command.alone().is_err());
    }

    /// What a search found before every source answered shows while it goes on; what an
    /// earlier search found doesn't.
    #[test]
    fn early_results_show_while_searching() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::write(dir.path().join("gui.json"), r#"{"covers": false}"#).unwrap();
        let config = Config::load(&paths).unwrap();
        let ctx = Rc::new(Ctx {
            sources: Vec::new(),
            db: Db::open(&paths.db_file).unwrap(),
            config: config.clone(),
            tracking: None,
        });
        let data = dir.path().to_path_buf();
        let started = Started {
            in_use: InUse::mark_or_warn(&paths),
            latest: Rc::new(RefCell::new(ctx.clone())),
            ctx,
            sources: Vec::new(),
            sources_page: sources::Page::new(paths.db_file.clone(), paths.plugins_dir.clone()),
            covers: Covers::new(data.join("covers")),
            settings: settings::Store::new(&data),
            local: Arc::new(LocalSource::new(config.local_roots())),
            novels: Arc::new(LocalNovels::new(config.local_roots())),
            paths,
            config,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut h = crate::snapshots::Harness::from(started, rt);
        h.app.welcome = None;
        let on = |title: &str, sources: &[&str]| {
            let sources = (sources.iter())
                .map(|s| {
                    let manga = hon_core::model::MangaRef {
                        source: SourceId::new(s, s),
                        id: title.into(),
                        title: title.into(),
                        alt_titles: Vec::new(),
                        url: String::new(),
                    };
                    SourceSummary::new(manga, Vec::new())
                })
                .collect();
            Arc::new(SearchOutcome {
                groups: vec![TitleGroup {
                    kind: Kind::Manga,
                    keys: vec![title.to_lowercase()],
                    title: title.into(),
                    sources,
                    unavailable: Vec::new(),
                }],
                failures: Vec::new(),
            })
        };
        let found = |title: &str| on(title, &["a"]);
        let shown = |h: &crate::snapshots::Harness| {
            (h.app.outcome.as_ref()).map(|o| o.groups[0].title.clone())
        };
        h.app.searching = true;
        h.app.generation = 2;
        h.send(Message::SearchedSome(1, found("Before")));
        assert_eq!(shown(&h), None);
        h.send(Message::SearchedSome(2, found("Early")));
        assert_eq!(shown(&h).as_deref(), Some("Early"));
        assert!(h.app.searching, "still asking the slower sources");
        h.send(Message::Searched(2, found("All")));
        assert_eq!(shown(&h).as_deref(), Some("All"));
        assert!(!h.app.searching);

        // A result opened early takes in the sources that answer after.
        h.app.searching = true;
        h.app.generation = 3;
        h.send(Message::SearchedSome(3, found("Early")));
        h.send(Message::OpenResult(0));
        let on_sources = |h: &crate::snapshots::Harness| {
            let group = h.app.tab().and_then(|t| t.series.group.as_ref());
            group.map_or(0, |g| g.sources.len())
        };
        assert_eq!(on_sources(&h), 1);
        h.send(Message::Searched(3, on("Early", &["a", "b"])));
        assert_eq!(on_sources(&h), 2);
    }

    #[test]
    fn a_restart_into_an_update_waits_for_work_it_would_cut_short() {
        use crate::backup::Msg;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("gui.json"), r#"{"covers": false}"#).unwrap();
        let mut h = open_at(dir.path());
        assert_eq!(h.app.restart_waits_for(), None);

        // Under way until its answer is in, which nothing here waits for.
        let file = dir.path().join("backup.zip");
        let _saving = h.app.update(Message::Backup(Msg::SaveTo(Some(file))));
        h.app.new_version = new_version::State::Installed(
            new_version::Release::fake("9.9.9", true),
            "/nowhere/hon-gui".into(),
        );
        let restart = Message::NewVersion(new_version::Msg::Restart);
        assert!(h.app.update(restart).is_none());
        assert_eq!(
            h.app.notes,
            ["hon is still saving a backup. Restart once that's done."]
        );
        h.send(Message::Backup(Msg::Saved(Ok("Saved.".into()))));
        assert_eq!(h.app.restart_waits_for(), None);

        let (_, handle) = Task::<Message>::none().abortable();
        h.app.exporting = Some(Exporting {
            series: 1,
            done: 0,
            total: 9,
            dest: "/nowhere/A Novel.epub".into(),
            _task: handle.abort_on_drop(),
        });
        let why = h.app.restart_waits_for().unwrap();
        assert!(why.contains("exporting an EPUB"), "{why}");
        assert!(h.app.restore_waits_for().is_some());
        h.send(Message::StopExport);
        assert_eq!(h.app.restart_waits_for(), None);

        for n in ["1", "2"] {
            let chapter = ChapterRef {
                source: local::id(),
                id: n.into(),
                number: ChapterNo::parse(n).unwrap(),
                title: None,
                published: None,
            };
            h.app.downloads.push(1, "Title", chapter);
        }
        let why = h.app.restart_waits_for().unwrap();
        assert!(why.contains("2 chapters are still on the way"), "{why}");
    }

    /// A tab restored at start reads from the chapters saved last time, before the look-up
    /// is back; a chapter the look-up finds then is one the reader can go on to.
    #[test]
    fn a_restored_tab_reads_from_saved_chapters() {
        use hon_core::download::{Format, chapter_path, test_images, write_chapter};
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::write(dir.path().join("gui.json"), r#"{"covers": false}"#).unwrap();
        let downloads = &paths.default_download_dir;
        for n in ["1", "2", "3"] {
            let path = chapter_path(
                downloads,
                "Title",
                ChapterNo::parse(n).unwrap(),
                Format::Cbz,
            );
            write_chapter(
                &vec![test_images::png(); 2],
                Format::Cbz,
                &path,
                &hon_core::comicinfo::NOTHING,
            )
            .unwrap();
        }
        let series = downloads.join("Title");
        let config = Config::load(&paths).unwrap();
        let ctx = Rc::new(Ctx {
            sources: Vec::new(),
            db: Db::open(&paths.db_file).unwrap(),
            config: config.clone(),
            tracking: None,
        });
        let data = dir.path().to_path_buf();
        let started = Started {
            in_use: InUse::mark_or_warn(&paths),
            latest: Rc::new(RefCell::new(ctx.clone())),
            ctx,
            sources: Vec::new(),
            sources_page: sources::Page::new(paths.db_file.clone(), paths.plugins_dir.clone()),
            covers: Covers::new(data.join("covers")),
            settings: settings::Store::new(&data),
            local: Arc::new(LocalSource::new(config.local_roots())),
            novels: Arc::new(LocalNovels::new(config.local_roots())),
            paths,
            config,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut h = crate::snapshots::Harness::from(started, rt);
        h.app.welcome = None;
        h.send(Message::OpenLocal(series));
        let id = h.app.tab().unwrap().series.series.id;
        let saved = h.app.tab().unwrap().series.group.clone().unwrap();
        // As restored: the chapters not known yet, and the reader to open once they are.
        let tab = h.app.tab_mut().unwrap();
        tab.series.group = None;
        tab.resume = true;
        h.send(Message::Remembered(id, Box::new(saved.clone())));
        let count = |h: &crate::snapshots::Harness| h.app.reader().map(|r| r.chapter_count());
        assert_eq!(count(&h), Some(3), "read from what was saved");

        // The look-up, back later, has a chapter 4.
        let mut found = saved.clone();
        let last = found.sources[0].chapters.last().unwrap().clone();
        found.sources[0].chapters.push(ChapterRef {
            id: "4".into(),
            number: ChapterNo::parse("4").unwrap(),
            ..last
        });
        h.send(Message::Known(id, false, Some(Box::new(found))));
        assert_eq!(count(&h), Some(4));
        // A saved list coming in after the look-up changes nothing.
        h.send(Message::Remembered(id, Box::new(saved)));
        assert_eq!(count(&h), Some(4));
    }

    /// The shelf's scan doesn't open every file, so a series opened from it gets the titles
    /// in its files' ComicInfo after.
    #[test]
    fn a_series_opened_from_the_shelf_gets_its_chapter_titles() {
        use hon_core::comicinfo::ComicInfo;
        use hon_core::download::{Format, chapter_path, test_images, write_chapter};
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::write(dir.path().join("gui.json"), r#"{"covers": false}"#).unwrap();
        let downloads = &paths.default_download_dir;
        let one = ChapterNo::parse("1").unwrap();
        let path = chapter_path(downloads, "Title", one, Format::Cbz);
        let info = ComicInfo {
            title: Some("The Fall".into()),
            ..hon_core::comicinfo::NOTHING
        };
        write_chapter(&[test_images::png()], Format::Cbz, &path, &info).unwrap();
        let series = downloads.join("Title");
        let config = Config::load(&paths).unwrap();
        let ctx = Rc::new(Ctx {
            sources: Vec::new(),
            db: Db::open(&paths.db_file).unwrap(),
            config: config.clone(),
            tracking: None,
        });
        let data = dir.path().to_path_buf();
        let started = Started {
            in_use: InUse::mark_or_warn(&paths),
            latest: Rc::new(RefCell::new(ctx.clone())),
            ctx,
            sources: Vec::new(),
            sources_page: sources::Page::new(paths.db_file.clone(), paths.plugins_dir.clone()),
            covers: Covers::new(data.join("covers")),
            settings: settings::Store::new(&data),
            local: Arc::new(LocalSource::new(config.local_roots())),
            novels: Arc::new(LocalNovels::new(config.local_roots())),
            paths,
            config,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut h = crate::snapshots::Harness::from(started, rt);
        h.app.welcome = None;
        h.send(Message::OpenLocal(series));
        let chapters = h.app.tab().unwrap().series.chapters();
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].title.as_deref(), Some("The Fall"));
    }

    /// Showing a reading tab again keeps the chapter and the spot in it, though the strip it
    /// draws anew starts at the top, which lies in the chapter loaded above.
    #[test]
    fn a_tab_shown_again_reads_on_where_it_was() {
        use hon_core::download::{Format, chapter_path, test_images, write_chapter};
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::write(dir.path().join("gui.json"), r#"{"covers": false}"#).unwrap();
        let downloads = &paths.default_download_dir;
        for n in ["1", "2", "3"] {
            let path = chapter_path(
                downloads,
                "Title",
                ChapterNo::parse(n).unwrap(),
                Format::Cbz,
            );
            write_chapter(
                &vec![test_images::png(); 4],
                Format::Cbz,
                &path,
                &hon_core::comicinfo::NOTHING,
            )
            .unwrap();
        }
        let series = downloads.join("Title");
        let config = Config::load(&paths).unwrap();
        let db = Db::open(&paths.db_file).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = Rc::new(Ctx {
            sources: Vec::new(),
            db,
            config: config.clone(),
            tracking: None,
        });
        let data = dir.path().to_path_buf();
        let started = Started {
            in_use: InUse::mark_or_warn(&paths),
            latest: Rc::new(RefCell::new(ctx.clone())),
            ctx: ctx.clone(),
            sources: Vec::new(),
            sources_page: sources::Page::new(paths.db_file.clone(), paths.plugins_dir.clone()),
            covers: Covers::new(data.join("covers")),
            settings: settings::Store::new(&data),
            local: Arc::new(LocalSource::new(config.local_roots())),
            novels: Arc::new(LocalNovels::new(config.local_roots())),
            paths,
            config,
        };
        let mut h = crate::snapshots::Harness::from(started, rt);
        h.app.welcome = None;
        h.send(Message::OpenLocal(series));
        h.send(Message::Read(1, 0));
        let reading = |h: &crate::snapshots::Harness| {
            let r = h.app.reader().expect("reading");
            (r.chapter().number.to_string(), r.offset())
        };
        assert_eq!(reading(&h).0, "2");

        // Up into the break above chapter 2: chapter 1 goes in above it.
        h.scroll_reader(60.0);
        let (chapter, at) = reading(&h);
        assert_eq!(chapter, "2");
        assert!(at > 60.0, "chapter 1 went in above: {at}");

        h.send(Message::SelectTab(None));
        h.send(Message::SelectTab(Some(0)));
        h.redraw();
        assert_eq!(reading(&h), ("2".into(), at));
    }

    /// The mouse's forward button goes again where back left: the screen, the series page,
    /// and the reader at its chapter; going anywhere else forgets it.
    #[test]
    fn forward_goes_again_where_back_left() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::write(dir.path().join("gui.json"), r#"{"covers": false}"#).unwrap();
        let config = Config::load(&paths).unwrap();
        let db = Db::open(&paths.db_file).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = Rc::new(Ctx {
            sources: Vec::new(),
            db,
            config: config.clone(),
            tracking: None,
        });
        let data = dir.path().to_path_buf();
        let started = Started {
            in_use: InUse::mark_or_warn(&paths),
            latest: Rc::new(RefCell::new(ctx.clone())),
            ctx: ctx.clone(),
            sources: Vec::new(),
            sources_page: sources::Page::new(paths.db_file.clone(), paths.plugins_dir.clone()),
            covers: Covers::new(data.join("covers")),
            settings: settings::Store::new(&data),
            paths,
            local: Arc::new(LocalSource::new(config.local_roots())),
            novels: Arc::new(LocalNovels::new(config.local_roots())),
            config,
        };
        let mut h = crate::snapshots::Harness::from(started, rt);
        h.app.welcome = None;

        h.send(Message::Nav(Screen::History));
        let view = open_series(&ctx.db, group(&["title"]), Path::new("/nowhere")).unwrap();
        let id = view.series.id;
        h.app.show(view);
        h.send(Message::Known(id, false, Some(Box::new(group(&["title"])))));
        h.send(Message::Read(1, 0));
        let two = ChapterNo::parse("2").unwrap();
        let reading = |h: &crate::snapshots::Harness| h.app.reader().map(|r| r.chapter().number);
        assert_eq!(reading(&h), Some(two));

        // Back: the reader closes, then the series page, then the screen goes home.
        h.send(Message::ReaderEscape(window::Mode::Windowed));
        assert_eq!(reading(&h), None);
        h.send(Message::MouseBack);
        assert!(h.app.tab().is_none(), "the series page closed");
        h.send(Message::MouseBack);
        assert_eq!(h.app.screen, Screen::Home);

        // Forward: each again, in turn.
        h.send(Message::Forward);
        assert_eq!(h.app.screen, Screen::History);
        h.send(Message::Forward);
        assert_eq!(h.app.tab().map(|t| t.series.series.id), Some(id));
        h.send(Message::Forward);
        assert_eq!(
            reading(&h),
            Some(two),
            "the reader, in the chapter it closed in"
        );
        h.send(Message::Forward);
        assert_eq!(reading(&h), Some(two), "nothing further ahead");

        // Going somewhere else after Back leaves nothing ahead.
        h.send(Message::ReaderEscape(window::Mode::Windowed));
        h.send(Message::MouseBack);
        h.send(Message::Nav(Screen::Discover));
        h.send(Message::Forward);
        assert_eq!(h.app.screen, Screen::Discover);
        assert!(h.app.tab().is_none());
    }

    /// Starting while logged in takes the AniList list into the library and puts the
    /// library on it; opening a series never picked asks which entry it is.
    #[test]
    fn anilist_list_and_first_open() {
        use hon_core::track::fake::Fake;
        use hon_core::track::login::Login;
        use hon_core::track::{Listed, Match, Status};

        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        // No covers or trending from AniList in a test.
        std::fs::write(dir.path().join("gui.json"), r#"{"covers": false}"#).unwrap();
        let config = Config::load(&paths).unwrap();
        let db = Db::open(&paths.db_file).unwrap();
        let dandadan = db.series(&["dandadan".into()], "Dandadan").unwrap();
        db.add_to_library(dandadan.id).unwrap();
        db.set_link(dandadan.id, ANILIST, "8", Some(2), None)
            .unwrap();
        let fake = Arc::new(Fake {
            list: vec![Listed {
                id: 1,
                title: "Bleach".into(),
                titles: vec!["Bleach".into()],
                kind: Kind::Manga,
            }],
            matches: vec![Match {
                id: 3,
                title: "Title".into(),
                format: Some("MANGA".into()),
                year: Some(2001),
                chapters: None,
                volumes: None,
                cover: None,
            }],
            ..Fake::default()
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tracking = {
            let _inside = rt.enter();
            let login = Login {
                token: "tok".into(),
                user_id: 8,
                name: "sem".into(),
            };
            Tracking::with(login, fake.clone(), &paths.db_file)
        };
        let ctx = Rc::new(Ctx {
            sources: Vec::new(),
            db,
            config: config.clone(),
            tracking: Some(tracking),
        });
        let data = dir.path().to_path_buf();
        let started = Started {
            in_use: InUse::mark_or_warn(&paths),
            latest: Rc::new(RefCell::new(ctx.clone())),
            ctx,
            sources: Vec::new(),
            sources_page: sources::Page::new(paths.db_file.clone(), paths.plugins_dir.clone()),
            covers: Covers::new(data.join("covers")),
            settings: settings::Store::new(&data),
            paths,
            local: Arc::new(LocalSource::new(config.local_roots())),
            novels: Arc::new(LocalNovels::new(config.local_roots())),
            config,
        };
        let mut h = crate::snapshots::Harness::from(started, rt);

        let mut library: Vec<String> = h.app.saved.iter().map(|s| s.title.clone()).collect();
        library.sort();
        assert_eq!(library, ["Bleach", "Dandadan"]);
        assert_eq!(*fake.saves.lock().unwrap(), [(2, 0, Status::Planning)]);
        assert_eq!(
            h.app.tracking.notice.as_deref(),
            Some(
                "1 series from your AniList list joined the library, and 1 series went on \
                 the list."
            )
        );
        assert!(h.app.prefs.tracked_lists["anilist:8"].contains(&1));

        let ctx = h.app.ctx.clone().unwrap();
        let view = open_series(&ctx.db, group(&["title"]), Path::new("/nowhere")).unwrap();
        let id = view.series.id;
        h.app.show(view);
        h.send(Message::Known(id, false, Some(Box::new(group(&["title"])))));
        assert!(
            h.app.tabs[0].series.linking.is_none(),
            "opening the page doesn't ask"
        );

        // Starting to read opens the reader and asks over it; "Not now" closes the question.
        h.send(Message::Continue);
        let asking = h.app.tabs[0].series.linking.as_ref().unwrap();
        assert_eq!(asking.found()[0].id, 3);
        assert!(h.app.tabs[0].reader.is_some(), "reading doesn't wait");
        h.send(Message::LinkLater(id));
        assert!(h.app.tabs[0].series.linking.is_none());
        h.app.tabs[0].reader = None;
        h.send(Message::Continue);
        assert!(
            h.app.tabs[0].series.linking.is_none(),
            "not asked again until hon restarts"
        );

        // ← → and Enter pick the match the selection is on.
        h.app.tabs[0].reader = None;
        h.app.not_now.clear();
        h.send(Message::Read(1, 4));
        h.send(Message::Key(press(Named::ArrowRight)));
        assert_eq!(
            h.app.tabs[0].series.linking.as_ref().unwrap().selected,
            0,
            "one match"
        );
        h.send(Message::Key(press(Named::Enter)));
        assert!(h.app.tabs[0].series.linking.is_none());
        assert!(h.app.tabs[0].reader.is_some());
        let link = ctx.db.link(id, ANILIST, "8").unwrap().unwrap();
        assert_eq!(link.remote_id, Some(3));
        assert_eq!(
            h.app.tabs[0].series.link.as_ref().unwrap().remote_id,
            Some(3)
        );
        h.app.tabs[0].reader = None;
        h.send(Message::Continue);
        assert!(
            h.app.tabs[0].series.linking.is_none(),
            "a linked series isn't asked about"
        );

        // Changing it from the page: asked again with the entry shown, and not tracking it.
        h.send(Message::ChangeLink(id));
        assert!(
            h.app.tabs[0]
                .series
                .linking
                .as_ref()
                .unwrap()
                .matches
                .is_some()
        );
        h.send(Message::Link(id, LinkChoice::DontTrack));
        let link = ctx.db.link(id, ANILIST, "8").unwrap().unwrap();
        assert_eq!(link.remote_id, None);
        assert_eq!(h.app.tabs[0].series.link.as_ref().unwrap().remote_id, None);
        h.send(Message::ChangeLink(id));
        let picked = h.app.tabs[0]
            .series
            .linking
            .as_ref()
            .unwrap()
            .matches
            .clone();
        h.send(Message::Link(
            id,
            LinkChoice::Link(picked.unwrap().unwrap()[0].clone()),
        ));

        // Added to the library once linked, it goes on the list.
        h.send(Message::ToggleLibrary(id));
        assert_eq!(
            fake.saves.lock().unwrap().last(),
            Some(&(3, 0, Status::Planning))
        );
    }
}
