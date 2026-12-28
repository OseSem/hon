//! Screens rendered to PNG in a headless gpui window, to look at by eye:
//!
//! `HON_HOME=<a copy of hon's files> HON_SNAPSHOTS=<dir> cargo test -p hon-gui --features runtime-shaders snapshots -- --ignored --test-threads=1`
//!
//! Tasks run here as the app would run them (searches, covers, scans), so use a copy of
//! hon's files without `anilist.json`: reading to a chapter's end marks it read. Window
//! and widget operations (full screen, focus, scrolling) do nothing here.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};

use futures::StreamExt;
use gpui::{AnyElement, AppContext, Context, HeadlessAppContext, IntoElement, Render, Window, px};
use image::RgbaImage;

use crate::root::Root;
use crate::task::{Done, Step, Task};
use crate::{App, Launch, Message, Screen, Shelf, Size, start, views};

/// The palette is one global, so two harnesses at once would draw in each other's colours.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

/// A headless gpui app that draws with the platform's renderer and text, with hon's fonts.
fn headless() -> HeadlessAppContext {
    let text = text_system();
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || {
        gpui_platform::current_headless_renderer()
    });
    cx.update(|cx| crate::theme::load_fonts(cx)).unwrap();
    // As the app does when it starts.
    let home = std::env::var_os("HON_HOME").map(PathBuf::from);
    if let Some(saved) = home.and_then(|home| crate::fonts::saved(&home)) {
        cx.update(|cx| crate::fonts::add(saved, cx)).unwrap();
    }
    crate::ui::image::decode_now(true);
    cx
}

/// The platform's text system. On macOS it's made directly: the platform it comes with
/// starts only on the main thread, and tests run on others.
fn text_system() -> Arc<dyn gpui::PlatformTextSystem> {
    #[cfg(target_os = "macos")]
    return Arc::new(gpui_platform_apple::AppleTextSystem::new());
    #[cfg(not(target_os = "macos"))]
    gpui_platform::current_platform(true).text_system()
}

/// Draws a window of `size` with `build`'s view, and takes its picture.
fn capture<V: Render + 'static, R>(
    cx: &mut HeadlessAppContext,
    size: Size,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    after: impl FnOnce(&mut V) -> R,
) -> (RgbaImage, R) {
    let window = cx
        .open_window(gpui::size(px(size.width), px(size.height)), |window, cx| {
            cx.new(|cx| build(window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    // A second frame draws what the first one asked to decode.
    window.update(cx, |_, window, _| window.refresh()).unwrap();
    cx.run_until_parked();
    let image = cx.capture_screenshot(window.into()).unwrap();
    let r = window
        .update(cx, |view, window, _| {
            let r = after(view);
            window.remove_window();
            r
        })
        .unwrap();
    cx.run_until_parked();
    (image, r)
}

/// `view` drawn alone in a window of `width` by `height`.
pub fn render(width: f32, height: f32, view: impl Fn() -> AnyElement + 'static) -> RgbaImage {
    struct Alone(Box<dyn Fn() -> AnyElement>);
    impl Render for Alone {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            (self.0)()
        }
    }
    let mut cx = headless();
    let view: Box<dyn Fn() -> AnyElement> = Box::new(view);
    capture(
        &mut cx,
        Size::new(width, height),
        move |_, _| Alone(view),
        |_| (),
    )
    .0
}

pub struct Harness {
    pub app: App,
    gpui: Option<HeadlessAppContext>,
    rt: tokio::runtime::Runtime,
    out: PathBuf,
    pub size: Size,
    _turn: MutexGuard<'static, ()>,
}

impl Harness {
    pub fn boot(out: &Path, launch: Launch) -> Harness {
        crate::abort_on_panic();
        let turn = one_at_a_time();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let started = {
            let _inside = rt.enter();
            start().map_err(|e| format!("{e:#}"))
        };
        let (app, task) = App::boot(started, launch, rt.handle().clone());
        let mut harness = Harness {
            app,
            gpui: None,
            rt,
            out: out.to_path_buf(),
            size: crate::WINDOW,
            _turn: turn,
        };
        harness.run(task);
        harness
    }

    /// The app booted from `started`, with nothing rendered: for tests that drive it.
    pub fn from(started: crate::Started, rt: tokio::runtime::Runtime) -> Harness {
        let turn = one_at_a_time();
        let (app, task) = App::boot(Ok(started), Launch::default(), rt.handle().clone());
        let mut harness = Harness {
            app,
            gpui: None,
            rt,
            out: PathBuf::new(),
            size: crate::WINDOW,
            _turn: turn,
        };
        harness.run(task);
        harness
    }

    /// The folder `shot` writes to, for a harness made with `from`.
    pub fn shots_to(&mut self, out: &Path) {
        self.out = out.to_path_buf();
    }

    /// The app over a new database in `dir` that knows these series, none in the library;
    /// and their ids.
    pub fn with_series(dir: &Path, titles: &[&str]) -> (Harness, Vec<i64>) {
        use hon::commands::Ctx;
        use hon::config::{Config, Paths};
        use std::cell::RefCell;
        use std::rc::Rc;

        let paths = Paths::under(dir);
        std::fs::write(dir.join("gui.json"), r#"{"covers": false}"#).unwrap();
        let config = Config::load(&paths).unwrap();
        let db = hon_core::db::Db::open(&paths.db_file).unwrap();
        let ids = titles
            .iter()
            .map(|t| db.series(&[t.to_lowercase()], t).unwrap().id)
            .collect();
        let ctx = Rc::new(Ctx {
            sources: Vec::new(),
            db,
            config: config.clone(),
            tracking: None,
        });
        let started = crate::Started {
            in_use: crate::InUse::mark_or_warn(&paths),
            latest: Rc::new(RefCell::new(ctx.clone())),
            ctx,
            sources: Vec::new(),
            sources_page: crate::sources::Page::new(
                paths.db_file.clone(),
                paths.plugins_dir.clone(),
            ),
            covers: crate::covers::Covers::new(dir.join("covers")),
            settings: crate::settings::Store::new(dir),
            local: Arc::new(hon_core::local::LocalSource::new(config.local_roots())),
            novels: Arc::new(hon_core::novels::LocalNovels::new(config.local_roots())),
            paths,
            config,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut h = Harness::from(started, rt);
        h.app.welcome = None;
        (h, ids)
    }

    /// Runs `task` and every task its messages lead to, until all are done.
    pub fn run(&mut self, task: Task<Message>) {
        self.run_watching(task, |_| {});
    }

    /// As `run`, calling `watch` after each message the app takes, to look at it midway.
    pub fn run_watching(&mut self, task: Task<Message>, mut watch: impl FnMut(&mut Harness)) {
        let mut queue = vec![task];
        while let Some(task) = queue.pop() {
            let (now, later) = task.into_parts();
            let mut later = futures::stream::select_all(later);
            let mut take =
                |h: &mut Harness, step: Step<Message>, queue: &mut Vec<Task<Message>>| {
                    let message = match step {
                        Step::Message(m) => m,
                        // Nothing to work on here: no window, no widgets.
                        Step::Op(_, then) => match then(Done::Nothing) {
                            Some(m) => m,
                            None => return,
                        },
                    };
                    queue.push(h.app.update(message));
                    watch(h);
                };
            for step in now {
                take(self, step, &mut queue);
            }
            while let Some(step) = self.rt.block_on(later.next()) {
                take(self, step, &mut queue);
            }
        }
    }

    pub fn send(&mut self, message: Message) {
        let task = self.app.update(message);
        self.run(task);
    }

    /// Lays the screen out without a GPU or fonts, for what depends on it: how far text
    /// scrolls, how pages are cut. Runs what that led to.
    pub fn draw(&mut self) {
        if self.app.window != self.size {
            self.send(Message::Resized(self.size));
        }
        let app = std::mem::replace(&mut self.app, App::empty(self.rt.handle().clone()));
        let cx = self.gpui.get_or_insert_with(|| {
            let text = Arc::new(gpui::NoopTextSystem::new());
            HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None))
        });
        let size = gpui::size(px(self.size.width), px(self.size.height));
        let window = cx
            .open_window(size, |_, cx| cx.new(|cx| Root::still(app, cx)))
            .unwrap();
        cx.run_until_parked();
        let (app, held) = window
            .update(cx, |root, window, _| {
                window.remove_window();
                (root.take_app(), root.take_held())
            })
            .unwrap();
        cx.run_until_parked();
        self.app = app;
        self.run(Task::batch(held.into_iter().map(Task::stream)));
    }

    /// Writes the screen as `<name>.png`.
    pub fn shot(&mut self, name: &str) {
        if self.app.window != self.size {
            self.send(Message::Resized(self.size));
        }
        let app = std::mem::replace(&mut self.app, App::empty(self.rt.handle().clone()));
        let cx = self.gpui.get_or_insert_with(headless);
        let (image, (app, held)) = capture(
            cx,
            self.size,
            |_, cx| Root::still(app, cx),
            |root| (root.take_app(), root.take_held()),
        );
        self.app = app;
        self.run(Task::batch(held.into_iter().map(Task::stream)));
        let path = self.out.join(format!("{name}.png"));
        // `<name>-<renderer>.png` from iced's days: `home` mustn't take `home-light.png` with it.
        for old in std::fs::read_dir(&self.out).into_iter().flatten().flatten() {
            let file = old.file_name().to_string_lossy().into_owned();
            let renderer = file
                .strip_prefix(&format!("{name}-"))
                .and_then(|rest| rest.strip_suffix(".png"));
            if renderer.is_some_and(|r| r == "tiny-skia" || r == "wgpu") {
                let _ = std::fs::remove_file(old.path());
            }
        }
        image.save(&path).unwrap();
    }

    /// Scrolls the reader's strip to `y`, as the wheel would, and hands the app what it says.
    pub fn scroll_reader(&mut self, y: f32) {
        let Some(id) = self.app.tab().map(|t| t.id) else {
            return;
        };
        self.send(Message::Reader(id, crate::reader::Msg::Scrolled(y)));
    }

    /// Draws the screen afresh, as after it was away. The strip keeps its scroll position
    /// by id while it's away, so being drawn again says nothing to the app: unlike iced's,
    /// there's no message to hand on.
    pub fn redraw(&mut self) {}

    /// The reader's strip as it is now: scrolled where the reader has it, which the view
    /// puts it at itself.
    pub fn shot_reader(&mut self, name: &str) {
        self.shot(name);
    }
}

/// Novels, from the library folders of `HON_HOME`, whose first one has a few volumes.
#[test]
#[ignore = "needs HON_HOME with EPUBs and HON_SNAPSHOTS"]
fn novels() {
    use crate::novel::{Msg as N, Side};
    use crate::settings::{Mode, Paper, TextSettings};
    let out = out_dir().expect("set HON_SNAPSHOTS to the folder the PNGs go to");
    let mut h = Harness::boot(&out, Launch::default());
    h.send(Message::Nav(Screen::Library(Shelf::Local)));
    h.shot("novel-library");
    let path = h.app.local_series().iter().find_map(|l| match &l.series {
        crate::on_disk::OnDisk::Novel(s) if s.volumes.len() > 1 => {
            Some(l.series.path().to_path_buf())
        }
        _ => None,
    });
    h.send(Message::OpenLocal(path.expect("a novel of a few volumes")));
    h.shot("novel-series");
    h.send(Message::Read(2, 0));
    let id = h.app.tab().unwrap().id;
    let text = move |h: &mut Harness, msg: N| h.send(Message::Text(id, msg));
    let set = move |h: &mut Harness, change: &dyn Fn(&mut TextSettings)| {
        let mut new = h.app.text_reader().unwrap().settings().clone();
        change(&mut new);
        h.send(Message::Text(id, N::Set(Box::new(new))));
    };
    set(&mut h, &|s| *s = TextSettings::default());
    h.shot("novel-font");
    h.send(Message::SystemFont);
    h.shot("novel-strip-top");
    for _ in 0..3 {
        text(&mut h, N::Screen(true));
        h.shot("novel-strip");
    }
    let pose = |h: &mut Harness| {
        let tab = h.app.active.expect("reading");
        let reader = h.app.tabs[tab].reader.as_mut();
        let reader = reader.and_then(crate::reading::Reading::text_mut);
        reader.expect("a novel").pose_speaking();
    };
    pose(&mut h);
    h.shot("novel-speaking");
    text(&mut h, N::ToggleSpeech);
    h.send(Message::Help);
    h.shot("novel-keys");
    h.send(Message::Help);
    text(&mut h, N::ToggleBookmark);
    text(&mut h, N::Side(Some(Side::Contents)));
    h.shot("novel-contents");
    text(&mut h, N::Side(Some(Side::Bookmarks)));
    text(&mut h, N::OpenFind);
    text(&mut h, N::Find("Mira".into()));
    h.shot("novel-find");
    text(&mut h, N::CloseFind);
    text(&mut h, N::Side(None));
    set(&mut h, &|s| {
        s.mode = Mode::Pages;
        s.paper = Paper::Sepia;
    });
    h.shot("novel-pages");
    text(&mut h, N::Seek(0.0));
    h.shot("novel-pages-first");
    text(&mut h, N::Turn(1));
    h.shot("novel-pages-second");
    h.send(Message::Text(id, N::TogglePanel));
    h.shot("novel-panel");
    h.size = Size::new(390.0, 844.0);
    text(&mut h, N::TogglePanel);
    h.shot("novel-pages-narrow");
    set(&mut h, &|s| {
        s.mode = Mode::Strip;
        s.paper = Paper::App;
    });
    h.shot("novel-strip-narrow");
    h.size = crate::WINDOW;
    text(&mut h, N::Seek(1.0));
    for _ in 0..3 {
        text(&mut h, N::Screen(true));
        h.shot("novel-strip-next");
    }
    text(&mut h, N::Seek(0.4));
    text(&mut h, N::Close);
    let two = "Volume 2".to_string();
    h.send(Message::FoldVolume(two));
    h.shot("novel-series-after");
    h.size = Size::new(940.0, 700.0);
    h.shot("novel-series-small");
    h.size = crate::WINDOW;
    h.send(Message::Nav(Screen::Home));
    h.shot("novel-home");
    h.send(Message::Nav(Screen::Settings));
    h.shot("novel-settings");
}

fn out_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("HON_SNAPSHOTS")?);
    std::fs::create_dir_all(&dir).unwrap();
    Some(dir)
}

/// Scrolling a page draws the page again, but not the sidebar or top bar; a message that
/// changes what the sidebar shows draws it again.
#[test]
fn scrolling_leaves_the_shell_cached() {
    use crate::views::shell::{SIDEBAR_RENDERS, Shell, TOPBAR_RENDERS};
    use gpui::{ParentElement, Styled, div, point};

    struct Page {
        app: App,
        shell: Shell,
        renders: usize,
    }
    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            let rows = (0..80).map(|i| div().h(px(40.)).child(format!("row {i}")));
            let page = crate::ui::scrollable("page:cache-test", div().children(rows)).size_full();
            self.shell.frame(page.into_any_element())
        }
    }

    let _turn = one_at_a_time();
    let rt = tokio::runtime::Runtime::new().unwrap();
    // No text or GPU needed: only what gets drawn is counted.
    let text = Arc::new(gpui::NoopTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
    let app = App::empty(rt.handle().clone());
    let window = cx
        .open_window(gpui::size(px(1180.), px(900.)), |_, cx| {
            cx.new(|cx| Page {
                shell: Shell::new(&app, cx),
                app,
                renders: 0,
            })
        })
        .unwrap();
    cx.run_until_parked();
    let shell = || {
        (
            SIDEBAR_RENDERS.load(Ordering::Relaxed),
            TOPBAR_RENDERS.load(Ordering::Relaxed),
        )
    };
    let page = |cx: &mut HeadlessAppContext| window.update(cx, |p, _, _| p.renders).unwrap();
    let (before, pages) = (shell(), page(&mut cx));
    for _ in 0..3 {
        window
            .update(&mut cx, |_, window, cx| {
                let wheel = gpui::ScrollEvent {
                    position: point(px(700.), px(400.)),
                    delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-200.))),
                    ..Default::default()
                };
                window.dispatch_event(gpui::PlatformInput::Scroll(wheel), cx);
            })
            .unwrap();
        cx.run_until_parked();
    }
    assert!(
        crate::ui::scroll::offset("page:cache-test").1 > 0.0,
        "the page scrolled"
    );
    assert!(page(&mut cx) > pages, "the page drew again");
    assert_eq!(
        shell(),
        before,
        "the shell drew again while the page scrolled"
    );

    window
        .update(&mut cx, |p, _, cx| {
            p.app.screen = Screen::History;
            p.shell.sync(&p.app, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let (sidebar, topbar) = shell();
    assert_eq!(sidebar, before.0 + 1, "the sidebar drew the new screen");
    assert_eq!(topbar, before.1, "the top bar had nothing new");
}

/// A list says which rows are on screen once each time that changes, and again when it got
/// longer or started over.
#[test]
fn a_list_says_which_rows_are_on_screen() {
    use gpui::{ParentElement, Styled, div, point};
    use std::cell::RefCell;
    use std::ops::Range;
    use std::rc::Rc;

    struct Page {
        rows: usize,
        told: Rc<RefCell<Vec<Range<usize>>>>,
    }
    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let told = self.told.clone();
            crate::ui::rows("told-test", self.rows, |i, _, _| {
                div()
                    .h(px(40.))
                    .child(format!("row {i}"))
                    .into_any_element()
            })
            .on_shown(Rc::new(move |rows, _, _| told.borrow_mut().push(rows)))
            .size_full()
        }
    }

    let _turn = one_at_a_time();
    let text = Arc::new(gpui::NoopTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
    let told = Rc::new(RefCell::new(Vec::new()));
    let window = cx
        .open_window(gpui::size(px(400.), px(400.)), {
            let told = told.clone();
            |_, cx| cx.new(|_| Page { rows: 100, told })
        })
        .unwrap();
    cx.run_until_parked();
    let first = told.take();
    assert_eq!((first.len(), &first[0]), (1, &(0..10)));
    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    cx.run_until_parked();
    assert!(told.take().is_empty(), "drawn again, with nothing new");

    window
        .update(&mut cx, |_, window, cx| {
            let wheel = gpui::ScrollEvent {
                position: point(px(200.), px(200.)),
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-800.))),
                ..Default::default()
            };
            window.dispatch_event(gpui::PlatformInput::Scroll(wheel), cx);
        })
        .unwrap();
    cx.run_until_parked();
    let after = told.take();
    assert_eq!(after.last().map(|r| r.start), Some(20), "{after:?}");

    window
        .update(&mut cx, |page, _, cx| {
            page.rows = 130;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(told.take().len(), 1, "more rows came");

    let again = |cx: &mut HeadlessAppContext| {
        crate::ui::list::start_over("told-test");
        window.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        told.take()
    };
    for what in ["started over, at its top", "the same rows, read again"] {
        let rows = again(&mut cx);
        assert_eq!((rows.len(), &rows[0]), (1, &(0..10)), "{what}");
    }
}

/// Wheeling through 200 covers keeps the decoded ones off screen within the budget, as it
/// goes rather than at the next message; covers gone have their textures dropped; and the
/// covers a cached view shows stay, though gpui draws that view from its last paint.
#[test]
fn scrolling_covers_keeps_to_the_budget() {
    use crate::ui::image::{BUDGET, Held, kept};
    use crate::ui::{Picture, picture};
    use gpui::{Entity, ParentElement, StyleRefinement, Styled, div, point};
    use std::rc::Rc;

    const MIB: usize = 1 << 20;

    /// A cached part showing two covers, never notified: as the tab strip over a page.
    struct Strip {
        covers: Vec<Picture>,
        held: Held,
    }
    impl Render for Strip {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.held.redraw();
            div()
                .flex()
                .children(self.covers.iter().map(|c| picture(c).w(px(60.)).h(px(80.))))
        }
    }
    /// The window's root, which counts frames as Root does, over a list of covers.
    struct Shelf {
        strip: Entity<Strip>,
        covers: Rc<Vec<Picture>>,
    }
    impl Render for Shelf {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            crate::ui::image::next_frame(window, cx);
            let covers = self.covers.clone();
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    self.strip
                        .clone()
                        .cached(StyleRefinement::default().w_full().h(px(80.))),
                )
                .child(
                    crate::ui::rows("page:covers", covers.len(), move |i, _, _| {
                        // At its own size, so each keeps its 1 MiB however small it's drawn.
                        picture(&covers[i])
                            .w(px(100.))
                            .h(px(100.))
                            .object_fit(gpui::ObjectFit::None)
                            .into_any_element()
                    })
                    .flex_1()
                    .w_full(),
                )
        }
    }

    let _turn = one_at_a_time();
    crate::ui::image::decode_now(true);
    // A 512 × 512 cover is 1 MiB decoded.
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(512, 512)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let cover = || Picture::from_bytes(png.clone());
    let covers: Rc<Vec<Picture>> = Rc::new((0..200).map(|_| cover()).collect());
    let strip = vec![cover(), cover()];

    let text = Arc::new(gpui::NoopTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
    let window = {
        let (covers, strip) = (covers.clone(), strip.clone());
        cx.open_window(gpui::size(px(400.), px(900.)), move |_, cx| {
            cx.new(|cx| Shelf {
                strip: cx.new(|cx| Strip {
                    covers: strip,
                    held: Held::new(cx.entity_id()),
                }),
                covers,
            })
        })
        .unwrap()
    };
    cx.run_until_parked();

    let mut seen = std::collections::HashMap::new();
    let mut most = 0;
    for _ in 0..90 {
        window
            .update(&mut cx, |_, window, cx| {
                let wheel = gpui::ScrollEvent {
                    position: point(px(200.), px(500.)),
                    delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-250.))),
                    ..Default::default()
                };
                window.dispatch_event(gpui::PlatformInput::Scroll(wheel), cx);
            })
            .unwrap();
        cx.run_until_parked();
        for (i, c) in covers.iter().enumerate() {
            if let (_, _, Some(image)) = kept(c) {
                seen.insert(i, image.id);
            }
        }
        let (total, idle, _) = kept(&covers[0]);
        assert!(idle <= BUDGET, "{} MiB off screen", idle / MIB);
        most = most.max(total);
        for c in &strip {
            assert!(kept(c).2.is_some(), "a cover the strip shows went");
        }
    }
    assert!(
        crate::ui::scroll::offset("page:covers").1 > 19_000.0,
        "the list scrolled to its end"
    );
    assert_eq!(seen.len(), covers.len(), "every cover was drawn");
    // The budget, the covers on screen and those of the last two frames.
    assert!(
        most <= BUDGET + 40 * MIB,
        "{} MiB decoded at most",
        most / MIB
    );

    let gone: Vec<_> = seen
        .iter()
        .filter(|(i, _)| kept(&covers[**i]).2.is_none())
        .map(|(_, id)| *id)
        .collect();
    assert!(gone.len() > 100, "only {} covers went", gone.len());
    window
        .update(&mut cx, |_, window, _| {
            for id in &gone {
                assert!(
                    !window.has_image_frame_atlas_entry(*id, 0),
                    "a cover that went kept its texture"
                );
            }
            let idle: Vec<_> = covers[..180].iter().filter_map(|c| kept(c).2).collect();
            assert!(!idle.is_empty(), "some covers off screen are kept");
            for image in idle {
                assert!(
                    !window.has_image_frame_atlas_entry(image.id, 0),
                    "a cover kept off screen kept its texture"
                );
            }
            for c in &strip {
                let id = kept(c).2.unwrap().id;
                assert!(
                    window.has_image_frame_atlas_entry(id, 0),
                    "the strip's covers are drawn"
                );
            }
            let last = kept(&covers[199])
                .2
                .expect("the last cover is on screen")
                .id;
            assert!(window.has_image_frame_atlas_entry(last, 0));
        })
        .unwrap();
    crate::ui::image::decode_now(false);
}

/// A page lays out every cover, but only those on screen or half a window from it are
/// decoded, and at the size they're drawn; drawn bigger, one is decoded again bigger.
#[test]
fn covers_decode_near_the_screen_at_their_size() {
    use crate::ui::image::kept;
    use crate::ui::{Picture, picture};
    use gpui::{ParentElement, Styled, div};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Page {
        covers: Vec<Picture>,
        side: Rc<Cell<f32>>,
    }
    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            crate::ui::image::next_frame(window, cx);
            let side = px(self.side.get());
            div()
                .size_full()
                .overflow_hidden()
                .flex()
                .flex_col()
                .children(self.covers.iter().map(|c| {
                    picture(c)
                        .flex_none()
                        .w(side)
                        .h(side)
                        .object_fit(gpui::ObjectFit::Cover)
                }))
        }
    }

    let _turn = one_at_a_time();
    crate::ui::image::decode_now(true);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(512, 512)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let covers: Vec<Picture> = (0..40).map(|_| Picture::from_bytes(png.clone())).collect();
    let side = Rc::new(Cell::new(100.0));

    let text = Arc::new(gpui::NoopTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
    let window = {
        let (covers, side) = (covers.clone(), side.clone());
        cx.open_window(gpui::size(px(400.), px(600.)), move |_, cx| {
            cx.new(|_| Page { covers, side })
        })
        .unwrap()
    };
    cx.run_until_parked();
    let scale = window
        .update(&mut cx, |_, window, _| window.scale_factor())
        .unwrap();
    let decoded = |c: &Picture| kept(c).2.map(|image| image.size(0).width.0);
    let drawn = (100.0 * scale).ceil() as i32;
    // 600 points shown and 150 more ahead: covers 0 to 7.
    for c in &covers[..8] {
        assert_eq!(
            decoded(c),
            Some(drawn),
            "a cover near the screen, at its size"
        );
    }
    for c in &covers[8..] {
        assert_eq!(decoded(c), None, "a cover far below the screen");
    }
    let uploaded = |cx: &mut HeadlessAppContext, c: &Picture| {
        let id = kept(c).2.expect("decoded").id;
        window
            .update(cx, |_, window, _| window.has_image_frame_atlas_entry(id, 0))
            .unwrap()
    };
    for c in &covers[..5] {
        assert!(uploaded(&mut cx, c), "a cover on screen is on the GPU");
    }
    assert!(
        !uploaded(&mut cx, &covers[7]),
        "a cover decoded ahead but hidden isn't uploaded"
    );

    side.set(300.0);
    window
        .update(&mut cx, |_, _, cx| cx.refresh_windows())
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |_, _, cx| cx.refresh_windows())
        .unwrap();
    cx.run_until_parked();
    // Never bigger than the picture is.
    let wanted = ((300.0 * scale) as i32).min(512);
    assert!(drawn < wanted, "the test draws it bigger");
    let bigger = decoded(&covers[0]).unwrap();
    assert!(
        (wanted..=512).contains(&bigger),
        "drawn bigger, it's decoded bigger: {bigger}"
    );
    crate::ui::image::decode_now(false);
}

/// A cover drawn small and big in the same frame, as in a tab and a header, decodes once, at
/// the bigger size.
#[test]
fn a_cover_drawn_twice_decodes_once_at_the_bigger_size() {
    use crate::ui::image::kept;
    use crate::ui::{Picture, picture};
    use gpui::{ParentElement, Styled, div};

    struct Both(Picture);
    impl Render for Both {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            crate::ui::image::next_frame(window, cx);
            div()
                .flex()
                .child(picture(&self.0).w(px(20.)).h(px(20.)))
                .child(picture(&self.0).w(px(200.)).h(px(200.)))
        }
    }

    let _turn = one_at_a_time();
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(1024, 1024)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let cover = Picture::from_bytes(png.into_inner());
    let text = Arc::new(gpui::NoopTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
    let window = {
        let cover = cover.clone();
        cx.open_window(gpui::size(px(400.), px(400.)), move |_, cx| {
            cx.new(|_| Both(cover))
        })
        .unwrap()
    };
    cx.run_until_parked();
    let scale = window
        .update(&mut cx, |_, window, _| window.scale_factor())
        .unwrap();
    let image = kept(&cover).2.expect("the cover decoded");
    let id = image.id;
    assert_eq!(image.size(0).width.0, (200.0 * scale).ceil() as i32);
    window
        .update(&mut cx, |_, _, cx| cx.refresh_windows())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(kept(&cover).2.unwrap().id, id, "it wasn't decoded again");
}

/// A cover that shows and hides, drawn by a root that counts frames as Root does.
struct Maybe {
    cover: crate::ui::Picture,
    shown: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Render for Maybe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui::prelude::FluentBuilder;
        use gpui::{ParentElement, Styled, div};
        crate::ui::image::next_frame(window, cx);
        div()
            .size_full()
            .bg(gpui::black())
            .when(self.shown.get(), |d| {
                d.child(crate::ui::picture(&self.cover).w(px(100.)).h(px(100.)))
            })
    }
}

/// A red cover in a window of its own, shown, and what shows or hides it.
fn red_cover(
    cx: &mut HeadlessAppContext,
) -> (
    crate::ui::Picture,
    std::rc::Rc<std::cell::Cell<bool>>,
    gpui::WindowHandle<Maybe>,
) {
    let mut png = std::io::Cursor::new(Vec::new());
    RgbaImage::from_pixel(256, 256, image::Rgba([255, 0, 0, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let cover = crate::ui::Picture::from_bytes(png.into_inner());
    let shown = std::rc::Rc::new(std::cell::Cell::new(true));
    let window = {
        let (cover, shown) = (cover.clone(), shown.clone());
        cx.open_window(gpui::size(px(200.), px(200.)), move |_, cx| {
            cx.new(|_| Maybe { cover, shown })
        })
        .unwrap()
    };
    cx.run_until_parked();
    (cover, shown, window)
}

fn frames(cx: &mut HeadlessAppContext, window: gpui::WindowHandle<Maybe>, n: usize) {
    for _ in 0..n {
        window.update(cx, |_, window, _| window.refresh()).unwrap();
        cx.run_until_parked();
    }
}

/// A cover off screen for a few frames loses its texture but keeps its pixels, and comes
/// back from them without decoding. One whose pixels macOS took is decoded again, and the
/// zeros left are never uploaded.
#[test]
fn a_cover_off_screen_keeps_its_pixels_but_not_its_texture() {
    use crate::ui::image::kept;

    let _turn = one_at_a_time();
    crate::ui::image::decode_now(true);
    let text = Arc::new(gpui::NoopTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
    let (cover, shown, window) = red_cover(&mut cx);
    let on_gpu = |cx: &mut HeadlessAppContext, id| {
        window
            .update(cx, |_, window, _| window.has_image_frame_atlas_entry(id, 0))
            .unwrap()
    };
    let first = kept(&cover).2.expect("the cover decoded");
    assert!(on_gpu(&mut cx, first.id));

    shown.set(false);
    frames(&mut cx, window, 3);
    assert!(!on_gpu(&mut cx, first.id), "off screen, its texture went");
    assert_eq!(
        kept(&cover).2.map(|i| i.id),
        Some(first.id),
        "its pixels stayed"
    );

    shown.set(true);
    frames(&mut cx, window, 1);
    assert_eq!(
        kept(&cover).2.map(|i| i.id),
        Some(first.id),
        "not decoded again"
    );
    assert!(on_gpu(&mut cx, first.id), "uploaded again");

    // Only macOS takes pixels back.
    if cfg!(target_os = "macos") {
        shown.set(false);
        frames(&mut cx, window, 3);
        crate::alloc::purge(first.as_bytes(0).unwrap());
        shown.set(true);
        frames(&mut cx, window, 1);
        let again = kept(&cover).2.expect("decoded again");
        assert_ne!(again.id, first.id, "decoded again");
        assert!(!on_gpu(&mut cx, first.id), "the zeros were never uploaded");
        assert!(on_gpu(&mut cx, again.id));
    }
    crate::ui::image::decode_now(false);
}

/// Drawn by the GPU: a cover whose pixels macOS took while it was off screen shows red once
/// it's back, not the black of the zeros left.
#[cfg(target_os = "macos")]
#[test]
fn a_purged_cover_is_drawn_from_new_pixels_not_zeros() {
    use crate::ui::image::kept;

    let _turn = one_at_a_time();
    let mut cx = headless();
    let (cover, shown, window) = red_cover(&mut cx);
    let red = |cx: &mut HeadlessAppContext| {
        let shot = cx.capture_screenshot(window.into()).unwrap();
        let scale = window
            .update(cx, |_, window, _| window.scale_factor())
            .unwrap();
        let at = (50.0 * scale) as u32;
        let [r, g, b, _] = shot.get_pixel(at, at).0;
        r > 200 && g < 50 && b < 50
    };
    assert!(red(&mut cx), "the cover is drawn");
    let first = kept(&cover).2.expect("the cover decoded");

    shown.set(false);
    frames(&mut cx, window, 3);
    shown.set(true);
    frames(&mut cx, window, 1);
    assert!(red(&mut cx), "uploaded again from its pixels");

    shown.set(false);
    frames(&mut cx, window, 3);
    crate::alloc::purge(first.as_bytes(0).unwrap());
    shown.set(true);
    frames(&mut cx, window, 1);
    assert_ne!(
        kept(&cover).2.map(|i| i.id),
        Some(first.id),
        "decoded again"
    );
    assert!(red(&mut cx), "drawn from the new pixels");
    crate::ui::image::decode_now(false);
}

/// A pixel picture whose pixels macOS took isn't drawn, and its maker is told, once.
#[cfg(target_os = "macos")]
#[test]
fn a_purged_page_is_not_drawn_and_its_maker_is_told() {
    use crate::ui::{Picture, picture};
    use gpui::{ParentElement, Styled, div};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Page(Picture);
    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            crate::ui::image::next_frame(window, cx);
            div()
                .size_full()
                .child(picture(&self.0).w(px(100.)).h(px(100.)))
        }
    }

    let _turn = one_at_a_time();
    let page = Picture::from_rgba(256, 256, vec![200; 256 * 256 * 4]);
    let image = page.image().unwrap();
    let told = Rc::new(Cell::new(0));
    crate::ui::image::when_purged({
        let told = told.clone();
        Rc::new(move |_, _| told.set(told.get() + 1))
    });
    let text = Arc::new(gpui::NoopTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
    let window = {
        let page = page.clone();
        cx.open_window(gpui::size(px(200.), px(200.)), move |_, cx| {
            cx.new(|_| Page(page))
        })
        .unwrap()
    };
    cx.run_until_parked();
    let frame = |cx: &mut HeadlessAppContext| {
        window.update(cx, |_, window, _| window.refresh()).unwrap();
        cx.run_until_parked();
        window
            .update(cx, |_, window, _| {
                window.has_image_frame_atlas_entry(image.id, 0)
            })
            .unwrap()
    };
    assert!(frame(&mut cx), "drawn");
    assert!(!page.purged());

    crate::alloc::purge(image.as_bytes(0).unwrap());
    assert!(!frame(&mut cx), "not drawn once purged");
    assert!(page.purged());
    assert_eq!(told.get(), 1, "its maker was told");
    assert!(!frame(&mut cx));
    assert_eq!(told.get(), 1, "once");
}

/// A scrollbar's thumb drags its page, and keeps dragging once the pointer leaves the page,
/// until the button comes up; pressing the track brings the thumb there. The same for a
/// scrollable and for a list that measures its rows.
#[test]
fn scrollbars_drag_past_their_page() {
    use gpui::{
        ListAlignment, ListState, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
        MouseUpEvent, ParentElement, PlatformInput, Point, Styled, div, list, point,
    };

    struct Pages {
        list: ListState,
    }
    impl Render for Pages {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let rows = (0..80).map(|i| div().h(px(40.)).child(format!("row {i}")));
            let page = crate::ui::scrollable("page:drag-test", div().children(rows));
            let lines = list(self.list.clone(), |i, _, _| {
                div()
                    .h(px(30. + (i % 3) as f32 * 10.))
                    .child(format!("line {i}"))
                    .into_any_element()
            })
            .size_full();
            div()
                .size_full()
                .flex()
                .child(page.w(px(400.)).h_full())
                .child(div().relative().w(px(400.)).h_full().child(lines).child(
                    crate::ui::scroll::Bar::new("drag-test-list", self.list.clone()),
                ))
        }
    }

    let _turn = one_at_a_time();
    let text = Arc::new(gpui::NoopTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
    let state = ListState::new(80, ListAlignment::Top, px(400.));
    let window = {
        let list = state.clone();
        cx.open_window(gpui::size(px(800.), px(900.)), move |_, cx| {
            cx.new(|_| Pages { list })
        })
        .unwrap()
    };
    cx.run_until_parked();
    let send = |cx: &mut HeadlessAppContext, input: PlatformInput| {
        window
            .update(cx, |_, window, cx| {
                window.dispatch_event(input, cx);
            })
            .unwrap();
        cx.run_until_parked();
    };
    let at = |x: f32, y: f32| -> Point<gpui::Pixels> { point(px(x), px(y)) };
    let moved = |position, pressed: bool| {
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: pressed.then_some(MouseButton::Left),
            modifiers: Modifiers::default(),
        })
    };
    let down = |position| {
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        })
    };
    let up = |position| {
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
        })
    };
    let page = || crate::ui::scroll::offset("page:drag-test").1;
    let lines = || -f32::from(state.scroll_px_offset_for_scrollbar().y);

    // The scrollable: 3,200 points in 900, so a 253-point thumb at the top.
    send(&mut cx, moved(at(395., 100.), false));
    send(&mut cx, down(at(395., 100.)));
    send(&mut cx, moved(at(395., 200.), true));
    let inside = page();
    assert!(
        (inside - 100.0 / 646.875 * 2300.0).abs() < 1.0,
        "the thumb dragged the page to {inside}"
    );
    // Off the page, into the list beside it, and out of the window.
    send(&mut cx, moved(at(700., 400.), true));
    // 300 points of the thumb's 647-point travel.
    let outside = page();
    assert!(
        (outside - 300.0 / 646.875 * 2300.0).abs() < 1.0,
        "the drag stopped at the page's edge, at {outside}"
    );
    send(&mut cx, moved(at(900., 2000.), true));
    assert_eq!(page(), 2300.0, "a drag past the bottom stops at the end");
    send(&mut cx, up(at(900., 2000.)));
    send(&mut cx, moved(at(395., 100.), false));
    assert_eq!(page(), 2300.0, "the drag ended when the button came up");
    assert_eq!(lines(), 0.0, "the list beside it didn't move");

    // Pressing the track above the thumb brings the thumb's middle there.
    send(&mut cx, down(at(395., 300.)));
    send(&mut cx, up(at(395., 300.)));
    let jumped = page();
    assert!(
        (600.0..900.0).contains(&jumped),
        "the track press went to {jumped}"
    );

    // The list's bar, from the top, past the window's bottom. A list knows only the rows
    // it has drawn, so its end is where it was when the thumb was taken.
    send(&mut cx, moved(at(795., 50.), false));
    send(&mut cx, down(at(795., 50.)));
    send(&mut cx, moved(at(795., 300.), true));
    let part = lines();
    assert!(part > 0.0, "the list's thumb didn't move it");
    send(&mut cx, moved(at(300., 1500.), true));
    let end = f32::from(state.max_offset_for_scrollbar().y);
    assert!(
        lines() > part && (lines() - end).abs() < 1.0,
        "the list went to {} of {end}, from {part}",
        lines()
    );
    send(&mut cx, up(at(300., 1500.)));
    send(&mut cx, moved(at(300., 100.), false));
    assert!(
        (lines() - end).abs() < 1.0,
        "the drag ended with the button"
    );
    assert_eq!(page(), jumped, "the page beside it didn't move");
}

/// The wheel over a sideways rail scrolls the page it's on, not the rail; a sideways swipe
/// scrolls the rail.
#[test]
fn the_wheel_over_a_rail_scrolls_the_page() {
    use gpui::{ParentElement, PlatformInput, ScrollDelta, ScrollEvent, Styled, div, point};

    struct Page;
    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let tiles = (0..30).map(|i| {
                div()
                    .w(px(150.))
                    .h(px(200.))
                    .flex_none()
                    .child(format!("{i}"))
            });
            let rail = crate::ui::scrollable("rail-test", div().flex().children(tiles))
                .horizontal()
                .w_full()
                .h(px(200.));
            let rows = (0..40).map(|i| div().h(px(60.)).child(format!("row {i}")));
            crate::ui::scrollable("page:rail-test", div().child(rail).children(rows)).size_full()
        }
    }

    let _turn = one_at_a_time();
    let text = Arc::new(gpui::NoopTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
    let window = cx
        .open_window(gpui::size(px(800.), px(600.)), |_, cx| cx.new(|_| Page))
        .unwrap();
    cx.run_until_parked();
    let wheel = |cx: &mut HeadlessAppContext, x: f32, y: f32| {
        window
            .update(cx, |_, window, cx| {
                let event = ScrollEvent {
                    position: point(px(400.), px(100.)),
                    delta: ScrollDelta::Pixels(point(px(x), px(y))),
                    ..Default::default()
                };
                window.dispatch_event(PlatformInput::Scroll(event), cx);
            })
            .unwrap();
        cx.run_until_parked();
    };
    let offset = crate::ui::scroll::offset;
    let rail = crate::ui::scroll::handle("rail-test").max_offset().x;
    assert_eq!(
        rail,
        px(30. * 150. - 800.),
        "the rail scrolls as far as its tiles go"
    );
    wheel(&mut cx, 0., -120.);
    assert_eq!(offset("rail-test").0, 0.0, "the rail moved with the wheel");
    assert_eq!(offset("page:rail-test").1, 120.0, "the page didn't move");
    // The rail is now partly above the top; swipe sideways where it still shows.
    window
        .update(&mut cx, |_, window, cx| {
            let event = ScrollEvent {
                position: point(px(400.), px(40.)),
                delta: ScrollDelta::Pixels(point(px(-90.), px(0.))),
                touch_phase: gpui::TouchPhase::Started,
                ..Default::default()
            };
            window.dispatch_event(PlatformInput::Scroll(event), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        offset("rail-test").0,
        90.0,
        "a sideways swipe didn't move the rail"
    );
}

#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn snapshots() {
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    assert!(h.app.tabs().is_empty(), "start with no tabs open");
    h.shot("home");
    h.send(Message::Nav(Screen::History));
    h.shot("history");
    h.send(Message::Nav(Screen::Library(Shelf::All)));
    h.shot("library-all");
    h.send(Message::Nav(Screen::Library(Shelf::Local)));
    h.shot("library-local");
    let paths: Vec<PathBuf> = h
        .app
        .local_series()
        .iter()
        .map(|l| l.series.path().to_path_buf())
        .collect();
    if let [first, second, ..] = paths.as_slice() {
        // Tabs are for reading: the series read gets one, a series page only looked at doesn't.
        h.send(Message::OpenLocal(first.clone()));
        h.shot("local-series");
        h.send(Message::Continue);
        h.shot("local-reader");
        h.send(Message::SelectTab(None));
        h.send(Message::Nav(Screen::Library(Shelf::Local)));
        h.send(Message::OpenLocal(second.clone()));
        assert_eq!(h.app.reading_tabs().len(), 1, "a series page isn't a tab");
        h.shot("tabs");
        h.send(Message::SelectTab(Some(0)));
        assert!(
            h.app.tab().unwrap().reader.is_some(),
            "the first tab still reads"
        );

        // Opening hon again brings the tabs back, reading where it was.
        drop(h);
        h = Harness::boot(&out, Launch::default());
        assert_eq!(h.app.tabs().len(), 1, "the reading tab is restored");
        assert_eq!(h.app.active(), Some(0));
        assert!(
            h.app.tab().unwrap().reader.is_some(),
            "the shown tab reads again"
        );
        h.shot("tabs-restored");
        h.send(Message::CloseTab(0));
        assert!(h.app.tabs().is_empty());
    }
    // Another app hands over a file: it reads, at the page asked for, with its neighbours.
    let harbor = h.app.local_series().iter().find_map(|l| match &l.series {
        crate::on_disk::OnDisk::Comic(s) if s.title != "Field Notes" => {
            Some(s.chapters.get(1)?.path.clone())
        }
        _ => None,
    });
    if let Some(file) = harbor {
        let args = [
            file.to_string_lossy().into_owned(),
            "--page".into(),
            "2".into(),
        ];
        h.send(Message::Launched(Launch::parse(args.into_iter())));
        let tab = h.app.tab().expect("a tab for the file");
        let reader = tab.reader.as_ref().expect("reading the file");
        assert_eq!(reader.chapter().id, file.to_string_lossy());
        assert_eq!(
            tab.series.chapters().len(),
            2,
            "the other volume is there too"
        );
        h.shot("opened-file");
        h.send(Message::CloseTab(h.app.active().unwrap()));
    }
    // hon in the terminal hands over a series and chapter.
    let args = ["--read", "Field Notes", "--chapter", "2"].map(String::from);
    h.send(Message::Launched(Launch::parse(args.into_iter())));
    let tab = h.app.tab().expect("a tab for Field Notes");
    let reader = tab.reader.as_ref().expect("reading chapter 2");
    assert_eq!(reader.chapter().number.to_string(), "2");
    h.send(Message::CloseTab(h.app.active().unwrap()));

    // Library folders changed in the settings are read right away, and saved.
    let folders = h.app.config().unwrap().library.clone();
    if let Some(first) = folders.first().cloned() {
        let before = h.app.local_series().len();
        h.send(Message::RemoveFolder(0));
        assert!(
            h.app.local_series().len() < before,
            "the folder's series went"
        );
        h.send(Message::Picked(crate::Folder::Library, Some(first)));
        assert_eq!(h.app.local_series().len(), before);
        assert_eq!(h.app.config().unwrap().library.len(), folders.len());
    }
    h.send(Message::Nav(Screen::Settings));
    for pane in crate::views::Pane::ALL {
        h.send(Message::SettingsPane(pane));
        h.shot(&format!("settings-{pane:?}").to_lowercase());
    }
    // At the smallest window the settings list and the widest rows still fit.
    h.size = Size::new(940.0, 620.0);
    h.send(Message::SettingsPane(crate::views::Pane::Reading));
    h.shot("settings-narrow");
}

/// Settings → Appearance and the welcome, in hon's looks. Picks looks in the copy's
/// `gui.json`, and leaves it on Graphite.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn looks() {
    use crate::theme::source::Source;
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    h.send(Message::Nav(Screen::Settings));
    h.send(Message::SettingsPane(crate::views::Pane::Appearance));
    for (look, name) in [
        (Source::System, "system"),
        (Source::Graphite, "graphite"),
        (Source::Dark, "dark"),
        (Source::Light, "light"),
    ] {
        h.send(Message::Theme(look));
        h.shot(&format!("appearance-{name}"));
    }
    h.send(Message::Nav(Screen::Home));
    h.shot("home-light");
    h.send(Message::Theme(Source::System));
    h.shot("home-system");
    h.send(Message::Theme(Source::Light));
    h.send(Message::RunWelcome);
    for step in ["hello", "look", "reading", "library", "sources", "done"] {
        h.shot(&format!("welcome-{step}-light"));
        h.app.welcome.as_mut().unwrap().looked = true;
        h.app.welcome.as_mut().unwrap().picked_mode = true;
        h.app.welcome.as_mut().unwrap().picked_order = true;
        h.send(Message::Welcome(crate::welcome::Msg::Next));
    }
    h.size = Size::new(940.0, 620.0);
    h.send(Message::Welcome(crate::welcome::Msg::Back));
    h.shot("welcome-sources-small");
    h.send(Message::Theme(Source::Graphite));
    h.send(Message::WelcomeDone);
}

/// The Sources page, whole and searched. Use a copy of hon's files with a repo added.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn sources() {
    use crate::sources::Msg;
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    if h.app.welcome.is_some() {
        h.send(Message::WelcomeDone);
    }
    h.size = Size::new(h.size.width, 1400.0);
    h.send(Message::Nav(Screen::Sources));
    h.shot("sources");
    h.send(Message::Sources(Msg::Search("manga".into())));
    h.shot("sources-search");
    h.send(Message::Sources(Msg::Search("nothing like this".into())));
    h.shot("sources-search-none");
}

/// The reader's settings panel, with the click layouts drawn. Opens the first library series
/// from its source, so it needs the network.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn reader_panel() {
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    let id = h.app.library_entries()[0].series.id;
    h.send(Message::OpenEntry { id, read: true });
    let tab = h.app.tab().unwrap().id;
    h.send(Message::Reader(tab, crate::reader::Msg::TogglePanel));
    h.shot("reader-panel");
    // Esc in full screen only leaves full screen; out of it, Esc closes the reader.
    let reading = |h: &Harness| h.app.tab().is_some_and(|t| t.reader.is_some());
    assert!(reading(&h), "reading before Esc");
    h.send(Message::ReaderEscape(crate::task::window::Mode::Fullscreen));
    assert!(reading(&h), "still reading");
    h.send(Message::ReaderEscape(crate::task::window::Mode::Windowed));
    assert!(!reading(&h), "back to the chapters");
}

/// With "Hide and show the bars" off, a click on the page leaves the bars as they are, and
/// the panel's key says those parts do nothing. Opens the first library series from its
/// source, so it needs the network.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn clicks_can_leave_the_bars() {
    use crate::reader::{Msg as R, Setting};
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    let id = h.app.library_entries()[0].series.id;
    h.send(Message::OpenEntry { id, read: true });
    let tab = h.app.tab().unwrap().id;
    let hidden = |h: &Harness| {
        let reader = h.app.tab().unwrap().reader.as_ref().unwrap();
        reader.immersive()
    };
    h.send(Message::Reader(tab, R::Set(Setting::ClickBars(false))));
    h.send(Message::Reader(tab, R::Click));
    assert!(!hidden(&h), "the bars stay with clicks set to leave them");
    h.send(Message::Reader(tab, R::TogglePanel));
    h.shot("reader-panel-clicks-leave-bars");
    h.send(Message::Reader(tab, R::Set(Setting::ClickBars(true))));
    h.send(Message::Reader(tab, R::Click));
    assert!(hidden(&h), "a click hides the bars again once it's back on");
}

/// Two pages side by side, which should meet in the middle.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn two_pages() {
    use crate::reader::{Msg as R, Setting};
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    let id = h.app.library_entries()[0].series.id;
    h.send(Message::OpenEntry { id, read: true });
    let tab = h.app.tab().unwrap().id;
    h.send(Message::Reader(
        tab,
        R::Set(Setting::Mode(crate::settings::Mode::Pages)),
    ));
    h.send(Message::Reader(tab, R::Set(Setting::TwoPages(true))));
    h.send(Message::Reader(tab, R::Seek(2)));
    h.shot("two-pages");
}

/// The library as Mihon keeps it: empty until a series is added from its page, searchable,
/// and the same button taking it out again. Adds and removes in the copy's database.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn library() {
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    let ids: Vec<i64> = h
        .app
        .library_entries()
        .iter()
        .map(|e| e.series.id)
        .collect();
    for &id in &ids {
        if h.app.in_library(id) {
            h.send(Message::ToggleLibrary(id));
        }
    }
    h.send(Message::Nav(Screen::Library(Shelf::All)));
    h.shot("library-empty");
    h.send(Message::OpenEntry {
        id: ids[0],
        read: false,
    });
    h.shot("series-add");
    h.send(Message::ToggleLibrary(ids[0]));
    assert!(h.app.in_library(ids[0]));
    h.shot("series-in-library");
    h.send(Message::ToggleLibrary(ids[1]));
    h.send(Message::Nav(Screen::Library(Shelf::All)));
    h.shot("library-two");
    let title = h.app.library_entries()[1].series.title.clone();
    h.send(Message::LibrarySearch(title[..4].to_string()));
    assert_eq!(h.app.shelf(Shelf::All).len(), 1, "the search narrows it");
    h.shot("library-search");
    h.send(Message::LibrarySearch(String::new()));
    h.send(Message::ToggleLibrary(ids[0]));
    assert!(!h.app.in_library(ids[0]), "the same button takes it out");
}

/// Categories with none, a few, and many with long names; the popups; and a series' page. At
/// the usual window and at the narrowest. Changes the copy's database.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn categories() {
    use crate::categories::Msg;
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    h.app.welcome = None;
    let both = |h: &mut Harness, name: &str| {
        h.shot(name);
        h.size = crate::MIN_WINDOW;
        h.shot(&format!("{name}-narrow"));
        h.size = crate::WINDOW;
        h.send(Message::Resized(h.size));
    };
    let say = |h: &mut Harness, msg: Msg| h.send(Message::Categories(msg));
    let make = |h: &mut Harness, name: &str| {
        say(h, Msg::Draft(name.into()));
        say(h, Msg::Create);
        h.app.categories.all.last().unwrap().id
    };
    let paths: Vec<PathBuf> = (h.app.local_series().iter())
        .map(|l| l.series.path().to_path_buf())
        .collect();
    let mut ids = Vec::new();
    for path in paths {
        h.send(Message::OpenLocal(path));
        let id = h.app.tab().unwrap().series.series.id;
        if !h.app.in_library(id) {
            h.send(Message::ToggleLibrary(id));
        }
        ids.push(id);
    }
    assert!(ids.len() > 3, "HON_HOME needs a library folder of 4 series");
    let all = Message::Nav(Screen::Library(Shelf::All));
    h.send(all.clone());
    both(&mut h, "categories-none");
    say(&mut h, Msg::Edit);
    h.shot("categories-edit-none");

    let mut made = Vec::new();
    for name in ["Favourites", "Weekly", "To read", "Finished"] {
        made.push(make(&mut h, name));
    }
    say(&mut h, Msg::Close);
    for (i, &id) in ids.iter().enumerate() {
        say(&mut h, Msg::File(id));
        say(&mut h, Msg::Tick(made[i % 3]));
        if i % 4 == 0 {
            say(&mut h, Msg::Tick(made[3]));
        }
        if i == 1 {
            both(&mut h, "categories-file");
        }
        say(&mut h, Msg::Save);
    }
    h.send(all.clone());
    both(&mut h, "categories-all");
    h.send(Message::Nav(Screen::Library(Shelf::Category(made[0]))));
    both(&mut h, "categories-shelf");
    say(&mut h, Msg::Edit);
    both(&mut h, "categories-edit");
    say(&mut h, Msg::Rename(made[1]));
    h.shot("categories-rename");
    say(&mut h, Msg::Delete(made[1]));
    h.shot("categories-delete");
    say(&mut h, Msg::Keep);
    say(&mut h, Msg::Draft("weekly".into()));
    say(&mut h, Msg::Create);
    h.shot("categories-taken");
    say(&mut h, Msg::Close);
    h.send(Message::OpenEntry {
        id: ids[0],
        read: false,
    });
    both(&mut h, "categories-series");

    h.send(Message::ToggleLibrary(ids[0]));
    h.send(Message::ToggleLibrary(ids[0]));
    both(&mut h, "categories-add");
    say(&mut h, Msg::Save);

    // Many, and long ones.
    say(&mut h, Msg::Edit);
    make(
        &mut h,
        "Everything my sister told me to read before the summer is over and I still haven't",
    );
    make(
        &mut h,
        "いつか読むかもしれないけれど多分読まない長い長い名前の分類",
    );
    for i in 1..=18 {
        make(&mut h, &format!("Shelf number {i}"));
    }
    both(&mut h, "categories-many-edit");
    say(&mut h, Msg::Close);
    h.send(all);
    both(&mut h, "categories-many");
    say(&mut h, Msg::File(ids[0]));
    both(&mut h, "categories-many-file");
    say(&mut h, Msg::Close);
}

/// A series two sources title differently, found as one result once AniList's names for it
/// are in. Searches the sources and AniList, so it needs the network.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn joined_search() {
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    let query =
        std::env::var("HON_QUERY").unwrap_or_else(|_| "The Mortifying Ordeal of Being Seen".into());
    h.send(Message::Nav(Screen::Discover));
    h.send(Message::Query(query));
    h.send(Message::Search);
    h.shot("search-joined");
    let titles: Vec<String> = h
        .app
        .outcome
        .as_ref()
        .map(|o| o.groups.iter().map(|g| g.title.clone()).collect())
        .unwrap_or_default();
    eprintln!("results: {titles:?}");
    assert_eq!(titles.len(), 1, "one series, found under two names");
}

/// Tabs are for reading only: a series page opened from the library or Discover isn't one,
/// and closing the reader takes its tab away. Opens two library series from their sources.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn tabs_are_for_reading() {
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    for _ in 0..h.app.tabs().len() {
        h.send(Message::CloseTab(0));
    }
    let ids: Vec<i64> = h
        .app
        .library_entries()
        .iter()
        .map(|e| e.series.id)
        .collect();
    let (a, b) = (ids[0], ids[1]);
    h.send(Message::OpenEntry { id: a, read: false });
    assert!(h.app.reading_tabs().is_empty());
    assert!(!h.app.tab_strip_shown(), "no strip for a series page");
    h.send(Message::OpenEntry { id: b, read: false });
    assert_eq!(h.app.tabs().len(), 1, "one series page at a time");
    h.send(Message::OpenEntry { id: b, read: true });
    assert_eq!(h.app.reading_tabs().len(), 1, "reading makes it a tab");
    h.send(Message::Nav(Screen::Library(Shelf::All)));
    h.send(Message::OpenEntry { id: a, read: false });
    assert_eq!(h.app.reading_tabs().len(), 1);
    h.shot("tabs-series-page");
    let reading = h.app.reading_tabs()[0];
    h.send(Message::SelectTab(Some(reading)));
    assert_eq!(h.app.tabs().len(), 1, "leaving the series page closes it");
    h.send(Message::ReaderEscape(crate::task::window::Mode::Windowed));
    assert!(h.app.reading_tabs().is_empty(), "done reading, no tab");
    assert!(h.app.tab().is_some(), "its chapters still show");
}

/// The history screen alone, quicker than the whole tour.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn history() {
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    for _ in 0..h.app.tabs().len() {
        h.send(Message::CloseTab(0));
    }
    h.send(Message::Nav(Screen::History));
    h.shot("history");
}

/// Strip or pages is kept per series; the setting is the default for one read the first
/// time. Reads two library series from their sources.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn mode_per_series() {
    use crate::reader::{Msg as R, Setting};
    use crate::settings::Mode;
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    for _ in 0..h.app.tabs().len() {
        h.send(Message::CloseTab(0));
    }
    let ids: Vec<i64> = h
        .app
        .library_entries()
        .iter()
        .map(|e| e.series.id)
        .collect();
    let (manga, manhwa) = (ids[0], ids[1]);
    let default = h.app.prefs().reader.mode;
    let other = if default == Mode::Strip {
        Mode::Pages
    } else {
        Mode::Strip
    };
    let mode_of = |h: &Harness| {
        h.app
            .tab()
            .and_then(|t| t.reader.as_ref())
            .map(|r| r.pages().unwrap().mode())
    };

    h.send(Message::OpenEntry {
        id: manga,
        read: true,
    });
    let tab = h.app.tab().unwrap().id;
    h.send(Message::Reader(tab, R::Set(Setting::Mode(other))));
    assert_eq!(h.app.prefs().series_modes.get(&manga), Some(&other));
    assert_eq!(h.app.prefs().reader.mode, default, "the default stays");

    h.send(Message::OpenEntry {
        id: manhwa,
        read: true,
    });
    assert_eq!(
        mode_of(&h),
        Some(
            h.app
                .prefs()
                .series_modes
                .get(&manhwa)
                .copied()
                .unwrap_or(default)
        )
    );
    // Closed and opened again, as on another day.
    for _ in 0..h.app.tabs().len() {
        h.send(Message::CloseTab(0));
    }
    h.send(Message::OpenEntry {
        id: manga,
        read: true,
    });
    assert_eq!(mode_of(&h), Some(other), "the series keeps its own");
}

/// Settings in a short window: the pane scrolls, the list of panes beside it doesn't.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn settings_short() {
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    for _ in 0..h.app.tabs().len() {
        h.send(Message::CloseTab(0));
    }
    h.size = Size::new(940.0, 620.0);
    h.send(Message::Nav(Screen::Settings));
    h.send(Message::SettingsPane(crate::views::Pane::Appearance));
    h.shot("settings-short");
    h.send(Message::SettingsPane(crate::views::Pane::Reading));
    h.shot("settings-short-reading");
}

/// Settings → Backup: as it opens, with the backup at `HON_BACKUP` chosen, and once it's
/// restored into the copy.
#[test]
#[ignore = "needs HON_HOME, HON_SNAPSHOTS and HON_BACKUP"]
fn backup() {
    use crate::backup::Msg;
    let (Some(out), Some(file)) = (out_dir(), std::env::var_os("HON_BACKUP")) else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to, and HON_BACKUP to a backup");
    };
    let mut h = Harness::boot(&out, Launch::default());
    h.app.welcome = None;
    h.send(Message::Nav(Screen::Settings));
    h.send(Message::SettingsPane(crate::views::Pane::Backup));
    h.shot("backup");
    h.send(Message::Backup(Msg::Chosen(Some(file.into()))));
    h.shot("backup-chosen");
    h.send(Message::Backup(Msg::Settings(true)));
    h.shot("backup-settings");
    let full = std::mem::replace(&mut h.size, Size::new(940.0, 620.0));
    h.shot("backup-short");
    h.size = full;
    h.send(Message::Backup(Msg::Replace(true)));
    h.shot("backup-replace");
    h.send(Message::Backup(Msg::Repo(0, true)));
    h.send(Message::Backup(Msg::Restore));
    h.shot("backup-restored");
    h.send(Message::Nav(Screen::Library(Shelf::All)));
    h.shot("backup-library");
}

/// Settings → Tracking logged out, pasting a token, then logged in with a made-up login (in
/// the copy's `anilist.json`); and a series page asking which AniList entry it is.
/// AniList refuses the made-up login, so nothing changes there.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn tracking() {
    use hon_core::db::Link;
    use hon_core::track::Match;
    use hon_core::track::login::Login;

    use crate::tracking::{Msg, Picking};
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    assert!(
        h.app.ctx.as_ref().unwrap().tracking.is_none(),
        "use a copy without anilist.json"
    );
    h.send(Message::Nav(Screen::Settings));
    h.send(Message::SettingsPane(crate::views::Pane::Tracking));
    h.shot("tracking-logged-out");
    // As LogIn leaves it, without opening a browser.
    h.app.tracking.pasting = true;
    h.send(Message::Tracking(Msg::Token("not a real token".into())));
    h.send(Message::Tracking(Msg::Checked(Err(
        "AniList didn't accept that token".into(),
    ))));
    h.shot("tracking-refused");
    let login = Login {
        token: "not a real token".into(),
        user_id: 1,
        name: "snapshot".into(),
    };
    h.send(Message::Tracking(Msg::Checked(Ok(login))));
    assert!(h.app.logged_in(), "logging in starts tracking");
    // The made-up login can't fetch the list; that refusal isn't what's being looked at.
    h.app.tracking.error = None;
    h.app.tracking.syncing = false;
    h.app.tracking.notice = Some("Logged in to AniList as snapshot.".into());
    h.shot("tracking-logged-in");
    let size = h.size;
    h.size = Size::new(940.0, 620.0);
    h.shot("tracking-narrow");
    h.size = size;

    let m = |id, title: &str, year| Match {
        id,
        title: title.into(),
        format: Some("MANGA".into()),
        year: Some(year),
        chapters: None,
        volumes: None,
        cover: None,
    };
    let series = h.app.saved.first().cloned();
    let series = series.or_else(|| h.app.library.first().map(|e| e.series.clone()));
    if let Some(series) = series {
        h.send(Message::OpenEntry {
            id: series.id,
            read: false,
        });
        let i = h.app.tab_of(series.id).unwrap();
        let title = series.title.clone();
        let matches = vec![
            m(4, &title, 2016),
            m(5, &format!("{title}: Side Story"), 2019),
            m(6, &format!("{title} (Official Anthology)"), 2023),
        ];
        // The series' own cover stands in for AniList's posters, but one, still coming.
        let poster = h
            .app
            .cover(series.kind(), &title)
            .and_then(|c| c.image.clone());
        let picking = |selected| {
            let mut p = Picking::new(series.id, title.clone());
            p.matches = Some(Ok(matches.clone()));
            p.selected = selected;
            if let Some(poster) = &poster {
                p.posters.insert(4, poster.clone());
                p.posters.insert(5, poster.clone());
            }
            p
        };
        // Reading it the first time: the reader, with the question over it.
        h.app.tabs[i].series.link = None;
        h.send(Message::Continue);
        h.app.tabs[i].series.link = None;
        h.app.tabs[i].series.linking = Some(picking(0));
        h.shot("tracking-first-read");
        let narrow = h.size;
        h.size = Size::new(940.0, 620.0);
        h.shot("tracking-first-read-narrow");
        h.size = narrow;
        h.app.tabs[i].reader = None;
        // Linked: the AniList button on its page shows it, and opens the popup to change it.
        let view = &mut h.app.tabs[i].series;
        view.link = Some(Link {
            remote_id: Some(4),
            title: Some(title.clone()),
            synced: None,
        });
        view.linking = None;
        h.shot("tracking-linked");
        h.app.tabs[i].series.linking = Some(picking(1));
        h.shot("tracking-change");
    }
    h.send(Message::Nav(Screen::Settings));
    h.send(Message::Tracking(Msg::LogOut));
    assert!(!h.app.logged_in());
    h.shot("tracking-logged-out-again");
}

/// The screenshots in the READMEs. `HON_HOME` holds a library folder of
/// [Pepper&Carrot](https://www.peppercarrot.com) (CC BY 4.0), one folder of pages per
/// episode, and a `gui.json` with `"covers": false` so nothing is looked up on AniList.
/// Marks the first three episodes read and reads on into the fourth.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn readme() {
    use crate::reader::{Msg as R, Setting};
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    let path = h.app.local_series()[0].series.path().to_path_buf();
    h.send(Message::OpenLocal(path));
    let view = &h.app.tab().unwrap().series;
    let id = view.series.id;
    let read: Vec<_> = view.chapters().iter().take(3).map(|c| c.number).collect();
    for n in read {
        h.send(Message::ToggleRead(n));
    }
    if !h.app.library_entries().iter().any(|e| e.series.id == id) {
        h.send(Message::ToggleLibrary(id));
    }
    h.shot("readme-series");
    h.send(Message::Continue);
    let tab = h.app.tab().unwrap().id;
    h.send(Message::Reader(
        tab,
        R::Set(Setting::Mode(crate::settings::Mode::Pages)),
    ));
    h.send(Message::Reader(tab, R::Set(Setting::TwoPages(true))));
    h.send(Message::Reader(tab, R::Seek(2)));
    h.shot("readme-reader");
    h.send(Message::CloseTab(h.app.active().unwrap()));
    h.send(Message::Nav(Screen::Home));
    h.shot("readme-home");
}

/// Reading on from one chapter into the next in the strip, and back. `HON_HOME` holds a
/// library folder whose first series has three chapters or more, and a `gui.json` with
/// `"covers": false`.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn continuous() {
    use crate::reader::{Msg as R, Setting};
    use crate::settings::Mode;
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    let path = h.app.local_series()[0].series.path().to_path_buf();
    h.send(Message::OpenLocal(path));
    h.send(Message::Continue);
    let tab = h.app.tab().unwrap().id;
    let chapter = |h: &Harness| {
        let reader = h.app.tab().unwrap().reader.as_ref().unwrap();
        reader.chapter().number.to_string()
    };
    h.send(Message::Reader(tab, R::Set(Setting::Mode(Mode::Strip))));
    h.send(Message::Reader(tab, R::Chapter(1)));
    assert_eq!(chapter(&h), "2");

    // Down the strip until chapter 3 is the one being read.
    let mut y = 0.0;
    while chapter(&h) == "2" {
        y += 400.0;
        assert!(y < 20_000.0, "never reached chapter 3");
        h.scroll_reader(y);
    }
    assert_eq!(chapter(&h), "3");
    h.shot_reader("continuous-next");
    h.scroll_reader(y - 700.0);
    h.shot_reader("continuous-break");

    // Back up into chapter 2.
    h.scroll_reader(y - 1600.0);
    assert_eq!(chapter(&h), "2");

    // Up past its first page, chapter 1 loads above.
    h.scroll_reader(60.0);
    h.shot_reader("continuous-previous");
    let up = h
        .app
        .tab()
        .unwrap()
        .reader
        .as_ref()
        .unwrap()
        .pages()
        .unwrap()
        .offset();
    assert!(up > 60.0, "chapter 1's pages went in above: {up}");

    // Pages turn straight into the next chapter.
    h.send(Message::Reader(tab, R::Set(Setting::Mode(Mode::Pages))));
    h.send(Message::Reader(tab, R::Seek(u16::MAX)));
    h.send(Message::Reader(tab, R::Turn(1)));
    assert_eq!(chapter(&h), "3");
    h.shot("continuous-pages");
    h.send(Message::Reader(tab, R::Turn(-1)));
    assert_eq!(chapter(&h), "2");
    h.send(Message::Reader(tab, R::Set(Setting::Mode(Mode::Strip))));
    h.send(Message::Reader(tab, R::TogglePanel));
    h.shot("continuous-panel");
    h.send(Message::CloseTab(h.app.active().unwrap()));
}

/// Looks for new chapters of the library's series. Run it twice, taking the newest
/// chapters out of `series_chapter` in between, to see chapters turn up as new.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn updates() {
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    h.send(Message::CheckUpdates);
    assert!(h.app.checking.is_none(), "every series answered");
    eprintln!(
        "new chapters: {}, unread: {:?}, unseen: {}",
        h.app.updates.len(),
        h.app.unread,
        h.app.unseen
    );
    h.shot("updates-sidebar");
    h.send(Message::Nav(Screen::Updates));
    assert_eq!(h.app.unseen, 0, "seen once shown");
    h.shot("updates");
    h.send(Message::Nav(Screen::Library(Shelf::All)));
    h.shot("library-unread");
}

/// Downloads three chapters of a library series from its source, shooting the series page
/// and the Downloads screen midway, then deletes one.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn downloads() {
    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    let saved: Vec<i64> = h.app.saved_series().iter().map(|s| s.id).collect();
    let id = saved
        .into_iter()
        .find(|&id| {
            h.send(Message::OpenEntry { id, read: false });
            h.app
                .series()
                .is_some_and(|v| v.to_download(views::Batch::Next(3)).len() == 3)
        })
        .expect("a library series with three chapters to download");
    let view = h.app.series().unwrap();
    let title = view.series.title.clone();
    let wanted: Vec<_> = view
        .to_download(views::Batch::Next(3))
        .iter()
        .map(|c| c.number)
        .collect();
    eprintln!("downloading {title} chapters {wanted:?}");
    // Oldest first and unread only, so the chapters downloading are at the top.
    if h.app.newest_first() {
        h.send(Message::SortChapters);
    }
    h.send(Message::UnreadOnly(true));
    h.shot("series-before-download");

    let task = h.app.update(Message::DownloadMany(views::Batch::Next(3)));
    let (mut series_shot, mut queue_shot) = (false, false);
    h.run_watching(task, |h| {
        let Some(r) = &h.app.downloads.running else {
            return;
        };
        let half = r.total > 0 && r.done * 2 >= r.total;
        if half && !series_shot && h.app.series().is_some() {
            series_shot = true;
            h.shot("series-downloading");
        } else if half && series_shot && !queue_shot && h.app.downloads.waiting.is_empty() {
            queue_shot = true;
            h.send(Message::Nav(Screen::Downloads));
            h.shot("downloads-screen");
        }
    });
    assert!(series_shot && queue_shot, "shot midway");
    assert_eq!(h.app.downloads.pending(), 0);
    assert!(
        h.app.downloads.failed.is_empty(),
        "{:?}",
        h.app.downloads.failed
    );
    let dir = h.app.config().unwrap().download_dir.clone();
    let on_disk = hon_core::download::downloaded(&dir, &title, hon_core::model::Kind::Manga);
    let numbers: Vec<_> = on_disk.iter().map(|(n, _)| *n).collect();
    assert_eq!(numbers, wanted, "the three chapters are on disk");
    for (n, path) in &on_disk {
        let pages = hon_core::download::Chapter::open(path).unwrap().len();
        eprintln!("chapter {n}: {pages} pages in {}", path.display());
    }

    h.send(Message::OpenEntry { id, read: false });
    h.shot("series-downloaded");
    h.send(Message::DeleteDownload(wanted[0]));
    let left = hon_core::download::downloaded(&dir, &title, hon_core::model::Kind::Manga);
    assert_eq!(left.len(), 2, "one deleted");
    assert!(!h.app.series().unwrap().downloaded(wanted[0]));

    // The smallest window hon-gui allows.
    h.size = Size::new(940.0, 620.0);
    h.shot("series-downloaded-narrow");
    h.send(Message::Nav(Screen::Updates));
    h.shot("updates-narrow");
}

/// A newer hon in the sidebar and under Settings → About, at each step of installing it.
/// Build with `--features self-update`, or About leaves it out.
#[test]
#[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
fn new_version() {
    use crate::new_version::{Release, State};

    let Some(out) = out_dir() else {
        panic!("set HON_SNAPSHOTS to the folder the PNGs go to");
    };
    let mut h = Harness::boot(&out, Launch::default());
    for _ in 0..h.app.tabs().len() {
        h.send(Message::CloseTab(0));
    }
    let release = |here| Release::fake("9.9.9", here);
    h.send(Message::Nav(Screen::Settings));
    h.send(Message::SettingsPane(crate::views::Pane::About));
    for (name, state) in [
        ("unknown", State::Unknown),
        ("newest", State::Newest),
        ("available", State::Available(release(true))),
        ("elsewhere", State::Available(release(false))),
        ("installing", State::Installing(release(true), 42)),
        (
            "installed",
            State::Installed(release(true), PathBuf::from("/nowhere")),
        ),
    ] {
        h.app.new_version = state;
        h.shot(&format!("new-version-{name}"));
    }
    h.size = Size::new(940.0, 620.0);
    h.app.new_version = State::Available(release(false));
    h.shot("new-version-narrow");
    h.app.new_version = State::Installed(release(true), PathBuf::from("/nowhere"));
    let restart = crate::new_version::Msg::Restart;
    let long = "Restarting now would lose downloads: 12 chapters are still on the way. Wait for \
                them, or stop them under Downloads.";
    let update = &mut h.app.new_version;
    let _ = update.update(restart, Some(long.into()), &mut h.app.notes);
    h.shot("new-version-long-note");
}
