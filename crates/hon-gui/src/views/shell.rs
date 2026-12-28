//! The frame around the screens: the sidebar, the top bar and the tab strip, and what
//! floats over everything (notes, the keyboard shortcuts).
//!
//! The sidebar, top bar and tab strip are entities of their own, embedded with
//! `.cached(style)`: gpui keeps their last layout and paint until they're notified. Each
//! keeps the few values it draws ([`SidebarProps`], …); after every batch of messages
//! [`Shell::sync`] works them out from the app again and notifies only the parts whose
//! values changed. So scrolling a page, or a message that only changes the page, redraws
//! the page alone.

use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::AppContext;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Render, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, Window, div, px,
};
use hon_core::model::ChapterRef;
use hon_core::novels;

use super::common::{column, count_badge, row};
use super::{SIDEBAR_W, TITLEBAR};
use crate::new_version::{Msg as VersionMsg, State};
use crate::theme::{self, Color, Palette, alpha, colors, icon};
use crate::ui::{self, Picture};
use crate::{App, Message, SEARCH_INPUT, Screen, Shelf, send};

/// How tall the top bar is: the search field and its margins.
pub const TOPBAR_H: f32 = 62.0;
/// How tall the tab strip is.
pub const TAB_STRIP_H: f32 = 43.0;

/// How many times each part has been drawn, for checking that caching holds.
pub static SIDEBAR_RENDERS: AtomicUsize = AtomicUsize::new(0);
pub static TOPBAR_RENDERS: AtomicUsize = AtomicUsize::new(0);
pub static TABS_RENDERS: AtomicUsize = AtomicUsize::new(0);

/// What every part of the shell draws with, so a new look redraws them all.
#[derive(Debug, Clone, PartialEq)]
pub struct Paint {
    palette: Palette,
    glass: bool,
    /// Series bring their cover's color, as the tab strip's letter tiles do.
    cover_colors: bool,
}

impl Paint {
    fn now() -> Paint {
        Paint {
            palette: colors(),
            glass: theme::glass(),
            cover_colors: theme::cover_colors(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SidebarProps {
    current: Option<Screen>,
    unseen: usize,
    /// Downloads pending, while there are any downloads at all.
    downloads: Option<usize>,
    strip_shown: bool,
    new_version: State,
    paint: Paint,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TopbarProps {
    query: String,
    paint: Paint,
}

#[derive(Debug, Clone, PartialEq)]
struct TabProps {
    index: usize,
    title: String,
    label: String,
    cover: Option<Picture>,
    color: Option<Color>,
    on: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TabStripProps {
    library_on: bool,
    tabs: Vec<TabProps>,
    paint: Paint,
}

impl SidebarProps {
    fn of(app: &App) -> SidebarProps {
        let current = match (app.series(), app.screen) {
            (Some(_), _) => None,
            (None, Screen::Library(_)) => Some(Screen::Library(Shelf::All)),
            (None, screen) => Some(screen),
        };
        SidebarProps {
            current,
            unseen: app.unseen,
            downloads: (!app.downloads.is_empty()).then(|| app.downloads.pending()),
            strip_shown: app.tab_strip_shown(),
            new_version: app.new_version.clone(),
            paint: Paint::now(),
        }
    }
}

impl TopbarProps {
    fn of(app: &App) -> TopbarProps {
        TopbarProps {
            query: app.query.clone(),
            paint: Paint::now(),
        }
    }
}

/// Where in its series a tab is. The chapters of a book have only the names it gives them.
fn place(ch: &ChapterRef) -> String {
    match &ch.title {
        Some(title) if ch.source.slug() == novels::SLUG && ch.number.volume().is_none() => {
            title.clone()
        }
        _ => format!("{:#}", ch.number),
    }
}

impl TabStripProps {
    fn of(app: &App) -> TabStripProps {
        let tabs = app
            .tabs()
            .iter()
            .enumerate()
            .filter(|(_, t)| t.reading())
            .map(|(i, t)| {
                let title = t.series.series.title.clone();
                let label = match &t.reader {
                    Some(reader) => format!("{title} · {}", place(reader.chapter())),
                    None => title.clone(),
                };
                let art = app.cover(t.series.series.kind(), &title);
                TabProps {
                    index: i,
                    label,
                    cover: art.and_then(|c| c.image.clone()),
                    color: art.and_then(|c| c.color),
                    title,
                    on: app.active() == Some(i),
                }
            })
            .collect();
        TabStripProps {
            // A series page open counts as the library's, not a tab of its own.
            library_on: !app.tab().is_some_and(crate::Tab::reading),
            tabs,
            paint: Paint::now(),
        }
    }
}

pub struct Sidebar {
    props: SidebarProps,
}

pub struct Topbar {
    props: TopbarProps,
}

pub struct TabStrip {
    props: TabStripProps,
    /// Keeps the tabs' covers while gpui reuses the strip's last paint.
    held: ui::image::Held,
}

/// The shell's cached parts.
pub struct Shell {
    pub sidebar: Entity<Sidebar>,
    pub topbar: Entity<Topbar>,
    pub tabs: Entity<TabStrip>,
}

impl Shell {
    pub fn new(app: &App, cx: &mut gpui::App) -> Shell {
        Shell {
            sidebar: cx.new(|_| Sidebar {
                props: SidebarProps::of(app),
            }),
            topbar: cx.new(|_| Topbar {
                props: TopbarProps::of(app),
            }),
            tabs: cx.new(|cx| TabStrip {
                props: TabStripProps::of(app),
                held: ui::image::Held::new(cx.entity_id()),
            }),
        }
    }

    /// Hands each part what it draws now, notifying only those it changed for.
    pub fn sync(&self, app: &App, cx: &mut gpui::App) {
        let sidebar = SidebarProps::of(app);
        self.sidebar.update(cx, |s, cx| {
            if s.props != sidebar {
                s.props = sidebar;
                cx.notify();
            }
        });
        let topbar = TopbarProps::of(app);
        self.topbar.update(cx, |s, cx| {
            if s.props != topbar {
                s.props = topbar;
                cx.notify();
            }
        });
        let tabs = TabStripProps::of(app);
        self.tabs.update(cx, |s, cx| {
            if s.props != tabs {
                s.props = tabs;
                cx.notify();
            }
        });
    }

    /// The sidebar and top bar around a screen.
    pub fn frame(&self, main: AnyElement) -> AnyElement {
        let sidebar = self.sidebar.clone().cached(
            StyleRefinement::default()
                .w(px(SIDEBAR_W))
                .h_full()
                .flex_none(),
        );
        let topbar = self.topbar.clone().cached(
            StyleRefinement::default()
                .w_full()
                .h(px(TOPBAR_H))
                .flex_none(),
        );
        let page = theme::page()
            .on(div())
            .flex_1()
            .min_h_0()
            .w_full()
            .child(main);
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(sidebar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(topbar)
                    .child(page),
            )
            .into_any_element()
    }

    /// The tab strip along the window's top.
    pub fn strip(&self) -> AnyElement {
        self.tabs
            .clone()
            .cached(
                StyleRefinement::default()
                    .w_full()
                    .h(px(TAB_STRIP_H))
                    .flex_none(),
            )
            .into_any_element()
    }
}

/// Moves the window when the bar is pressed where nothing else takes the press.
fn drag_area<E: InteractiveElement>(e: E) -> E {
    e.on_mouse_down(MouseButton::Left, |_, window, _| {
        if !window.default_prevented() {
            window.start_window_move();
        }
    })
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        SIDEBAR_RENDERS.fetch_add(1, Ordering::Relaxed);
        sidebar(&self.props)
    }
}

impl Render for Topbar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        TOPBAR_RENDERS.fetch_add(1, Ordering::Relaxed);
        topbar(&self.props)
    }
}

impl Render for TabStrip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        TABS_RENDERS.fetch_add(1, Ordering::Relaxed);
        self.held.redraw();
        tab_strip(&self.props)
    }
}

fn sidebar(p: &SidebarProps) -> impl IntoElement {
    let c = colors();
    let item = |glyph: char, label: &'static str, screen: Screen, count: usize| {
        let active = p.current == Some(screen);
        ui::button(
            SharedString::from(label),
            theme::nav(active),
            Some(send(Message::Nav(screen))),
        )
        .w_full()
        .px(px(14.))
        .py(px(10.))
        .gap(px(14.))
        .child(ui::icon(glyph, 18.).text_color(if active { c.accent } else { c.muted }))
        .child(ui::text(label, 14., theme::SEMI).flex_1())
        .when(count > 0, |b| b.child(count_badge(count)))
    };
    let brand = drag_area(
        div()
            .id("brand")
            .w_full()
            // The tab strip clears the window buttons when it shows.
            .pt(px(if p.strip_shown { 0. } else { TITLEBAR } + 18.))
            .pr(px(14.))
            .pb(px(6.))
            .pl(px(14.))
            .child(ui::text("hon", 26., theme::BLACK)),
    );
    let mut nav = column(2.)
        .child(item(icon::HOME, "Home", Screen::Home, 0))
        .child(item(icon::COMPASS, "Discover", Screen::Discover, 0))
        .child(item(
            icon::LIBRARY,
            "Library",
            Screen::Library(Shelf::All),
            0,
        ))
        .child(item(icon::BELL, "Updates", Screen::Updates, p.unseen))
        .child(item(icon::HISTORY, "History", Screen::History, 0));
    if let Some(pending) = p.downloads {
        nav = nav.child(item(
            icon::DOWNLOAD,
            "Downloads",
            Screen::Downloads,
            pending,
        ));
    }
    nav = nav.child(item(icon::PUZZLE, "Sources", Screen::Sources, 0));
    let on = p.current == Some(Screen::Settings);
    let settings = ui::button(
        "settings",
        theme::nav(on),
        Some(send(Message::Nav(Screen::Settings))),
    )
    .w_full()
    .px(px(14.))
    .py(px(10.))
    .gap(px(14.))
    .child(ui::icon(icon::SETTINGS, 18.).text_color(if on { c.accent } else { c.muted }))
    .child(ui::text("Settings", 14., theme::SEMI));
    theme::sidebar()
        .on(div())
        .size_full()
        .flex()
        .flex_col()
        .child(brand)
        .child(
            ui::scrollable("sidebar", div().p(px(10.)).child(nav))
                .flex_1()
                .min_h_0()
                .w_full(),
        )
        .child(
            column(2.)
                .p(px(10.))
                .children(new_version(&p.new_version))
                .child(settings),
        )
}

/// The newer hon there is, and what a click does about it.
fn new_version(state: &State) -> Option<impl IntoElement> {
    let (glyph, label, msg) = match state {
        State::Available(r) if r.download.is_some() => (
            icon::DOWNLOAD,
            format!("Update to {}", r.version),
            Some(VersionMsg::Install),
        ),
        State::Available(r) => (
            icon::EXTERNAL,
            format!("Get hon {}", r.version),
            Some(VersionMsg::Page),
        ),
        State::Installing(_, percent) => (icon::DOWNLOAD, format!("Updating, {percent}%"), None),
        State::Installed(..) => (
            icon::REFRESH,
            "Restart to update".to_string(),
            Some(VersionMsg::Restart),
        ),
        State::Unknown | State::Checking | State::Newest | State::Failed(_) => return None,
    };
    let c = colors();
    let button = ui::button(
        "new-version",
        theme::nav(false),
        msg.map(|m| send(Message::NewVersion(m))),
    )
    .w_full()
    .px(px(14.))
    .py(px(10.))
    .gap(px(14.))
    .child(ui::icon(glyph, 18.).text_color(c.accent))
    .child(ui::text(label, 14., theme::SEMI).text_color(c.accent));
    Some(button)
}

fn topbar(p: &TopbarProps) -> impl IntoElement {
    let c = colors();
    let filled = !p.query.is_empty();
    let input = ui::text_input(SEARCH_INPUT, &p.query, "Search manga and novels")
        .on_input(crate::send_with(Message::Query))
        .on_submit(send(Message::Search))
        .look(theme::search)
        .font(theme::BODY, 14.)
        .w(px(380.))
        .h(px(36.))
        .pl(px(41.))
        .pr(px(40.));
    // Room for the x always, so the text doesn't shift when it shows.
    let clear = filled.then(|| {
        ui::button(
            "clear",
            theme::round_icon(false),
            Some(send(Message::ClearSearch)),
        )
        .p(px(6.))
        .child(ui::icon(icon::CLOSE, 13.))
    });
    let field = div()
        .relative()
        .flex_none()
        .child(input)
        .child(
            div()
                .absolute()
                .left(px(16.))
                .top_0()
                .h_full()
                .flex()
                .items_center()
                .child(ui::icon(icon::SEARCH, 15.).text_color(c.muted)),
        )
        .children(clear.map(|x| {
            div()
                .absolute()
                .right(px(8.))
                .top_0()
                .h_full()
                .flex()
                .items_center()
                .child(x)
        }));
    let help = ui::tip(
        ui::button("help", theme::bar_icon, Some(send(Message::Help)))
            .p(px(9.))
            .child(ui::icon(icon::KEYBOARD, 17.)),
        "Keyboard shortcuts",
    );
    theme::sidebar().on(drag_area(
        div()
            .id("topbar")
            .size_full()
            .flex()
            .flex_row()
            .items_center()
            .pt(px(14.))
            .pr(px(28.))
            .pb(px(12.))
            .pl(px(36.))
            .child(field)
            .child(div().flex_1())
            .child(help),
    ))
}

fn tab_strip(p: &TabStripProps) -> impl IntoElement {
    let c = colors();
    let library = ui::button(
        "tab-library",
        theme::nav(p.library_on),
        Some(send(Message::SelectTab(None))),
    )
    .px(px(12.))
    .py(px(7.))
    .gap(px(8.))
    .child(ui::icon(icon::LIBRARY, 14.))
    .child(ui::text("Library", 13., theme::SEMI));
    let mut strip = row(4.).flex_none().child(library);
    for t in &p.tabs {
        let close = ui::button(
            ("tab-close", t.index),
            theme::round_icon(false),
            Some(send(Message::CloseTab(t.index))),
        )
        .p(px(3.))
        .child(ui::icon(icon::CLOSE, 11.).text_color(if t.on { c.text } else { c.faint }));
        let cover = tiny_cover(t);
        let body = ui::button(
            ("tab", t.index),
            theme::nav(t.on),
            Some(send(Message::SelectTab(Some(t.index)))),
        )
        .w(px(220.))
        .px(px(8.))
        .py(px(5.))
        .gap(px(8.))
        .overflow_hidden()
        .child(cover)
        // Clipped, so a long title stops short of the close button.
        .child(
            div().flex_1().min_w_0().overflow_hidden().child(
                ui::text(SharedString::from(t.label.clone()), 13., theme::SEMI)
                    .text_color(if t.on { c.text } else { c.muted })
                    .whitespace_nowrap(),
            ),
        )
        .child(close);
        strip = strip.child(ui::button::on_middle_click(
            body,
            send(Message::CloseTab(t.index)),
        ));
    }
    theme::sidebar().on(drag_area(
        div()
            .id("tab-strip")
            .size_full()
            .pt(px(6.))
            .pr(px(12.))
            .pb(px(6.))
            // Clear of the window buttons on macOS.
            .pl(px(if cfg!(target_os = "macos") { 84. } else { 12. }))
            .child(ui::scrollable("tab-strip", strip).horizontal().size_full()),
    ))
}

fn tiny_cover(t: &TabProps) -> AnyElement {
    let frame = div()
        .relative()
        .w(px(14.))
        .h(px(20.))
        .flex_none()
        .rounded(px(3.))
        .overflow_hidden();
    if let Some(picture) = &t.cover {
        return frame
            .child(super::common::art(picture, 3.))
            .into_any_element();
    }
    let letter: String = t
        .title
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    theme::fill(theme::deep(t.color), 3.)
        .on(frame)
        .flex()
        .items_center()
        .justify_center()
        .child(ui::text(letter, 8., theme::BLACK).text_color(alpha(colors().text, 0.35)))
        .into_any_element()
}

/// The screen, with any notes over its bottom edge.
pub fn with_notes(screen: AnyElement, notes: &[String]) -> AnyElement {
    if notes.is_empty() {
        return screen;
    }
    let toast = theme::floating()
        .on(div())
        .id("notes")
        .occlude()
        .max_w(px(640.))
        .px(px(16.))
        .py(px(12.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(14.))
        // min_w_0, or a long note runs out of the toast instead of wrapping.
        .child(
            ui::text(notes.join("\n"), 13., theme::BODY)
                .flex_1()
                .min_w_0(),
        )
        .child(
            ui::button("dismiss", theme::ghost, Some(send(Message::Dismiss)))
                .px(px(12.))
                .py(px(5.))
                .child(ui::text("Dismiss", 12., theme::SEMI)),
        );
    div()
        .relative()
        .size_full()
        .child(screen)
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .p(px(24.))
                .flex()
                .flex_col()
                .justify_end()
                .items_center()
                .child(toast),
        )
        .into_any_element()
}

/// The keyboard shortcuts over the screen: a novel's reader has its own.
pub fn help(screen: AnyElement, novel: bool) -> AnyElement {
    let card = theme::floating()
        .on(div())
        .id("help")
        .occlude()
        .max_w(px(560.))
        .max_h_full()
        .overflow_y_scroll()
        .w_full()
        .p(px(28.))
        .flex()
        .flex_col()
        .gap(px(18.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            row(0.)
                .child(ui::text("Keyboard shortcuts", 22., theme::HEAVY).flex_1())
                .child(
                    ui::button(
                        "help-close",
                        theme::round_icon(false),
                        Some(send(Message::Help)),
                    )
                    .p(px(8.))
                    .child(ui::icon(icon::CLOSE, 16.)),
                ),
        )
        .child(shortcut_table(if novel { NOVEL_KEYS } else { MANGA_KEYS }));
    let close = send(Message::Help);
    div()
        .relative()
        .size_full()
        .child(screen)
        .child(
            theme::fill(alpha(colors().deep, 0.78), 0.)
                .on(div())
                .id("scrim")
                .occlude()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| close(window, cx))
                .child(card),
        )
        .into_any_element()
}

fn shortcut_table(reader: &'static [(&str, &str)]) -> impl IntoElement {
    let c = colors();
    let mut rows = column(10.);
    for (keys, what) in reader.iter().chain(APP_KEYS) {
        rows = rows.child(
            div()
                .flex()
                .flex_row()
                .gap(px(16.))
                .child(ui::text(*keys, 13., theme::BOLD).w(px(180.)).flex_none())
                .child(ui::text(*what, 13., theme::BODY).text_color(c.muted)),
        );
    }
    rows
}

const TAB_CLOSE: &str = if cfg!(target_os = "macos") {
    "⌘W"
} else {
    "Ctrl+W"
};
const TAB_PICK: &str = if cfg!(target_os = "macos") {
    "⌘1 … ⌘9"
} else {
    "Ctrl+1 … Ctrl+9"
};
/// Keys and what they do in the reader.
pub const MANGA_KEYS: &[(&str, &str)] = &[
    ("Space, Page Down", "Next screen or page"),
    ("Shift+Space, Page Up", "Previous screen or page"),
    ("↓ ↑, j k", "Scroll, or turn a page"),
    ("← →", "Turn a page, or change chapter in the strip"),
    ("n, p", "Next or previous chapter"),
    ("Home, End", "First or last page"),
    ("m", "Long strip or pages"),
    ("d", "Two pages side by side"),
    ("b", "Bookmark the page"),
    ("g", "Magnifying glass"),
    ("z", "Zoom; scroll to zoom, drag to move"),
    ("r", "Rotate the page"),
    ("s", "Save the page as an image"),
    ("a", "Scroll by itself; [ and ] change its speed"),
    ("t", "Pages and bookmarks"),
    ("o", "Reading settings"),
    ("f, F11", "Full screen"),
    ("Tab", "Hide or show the bars"),
    ("+ −", "Wider or narrower strip"),
    ("/", "Search"),
];
/// Keys and what they do while reading a novel.
pub const NOVEL_KEYS: &[(&str, &str)] = &[
    ("Space, Page Down", "Next screen or page"),
    ("Shift+Space, Page Up", "Previous screen or page"),
    ("↓ ↑, j k", "Scroll, or turn a page"),
    ("← →", "Turn a page, or change chapter when scrolling"),
    ("n, p", "Next or previous chapter"),
    ("Home, End", "Start or end of the chapter"),
    ("m", "Scroll or pages"),
    ("d", "Two pages side by side"),
    ("+ −", "Bigger or smaller text"),
    ("/", "Find in the chapter; Enter goes to the next"),
    ("r", "Read aloud, pause, go on"),
    ("b", "Bookmark the paragraph"),
    ("a", "Scroll by itself; [ and ] change its speed"),
    ("t", "Contents and bookmarks"),
    ("o", "Text settings"),
    ("f, F11", "Full screen"),
    ("Tab", "Hide or show the bars"),
];
/// Keys that do the same everywhere.
pub const APP_KEYS: &[(&str, &str)] = &[
    (TAB_CLOSE, "Close the tab"),
    (TAB_PICK, "Show the library, or a tab"),
    ("Ctrl+Tab", "Next tab"),
    ("?", "These shortcuts"),
    ("Esc, mouse back", "Back"),
    ("Mouse forward", "Forward again, after Back"),
];
