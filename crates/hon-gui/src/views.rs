//! Everything but the reader: the sidebar and top bar, home, discover, library, a series
//! and settings.

use std::time::Duration;

use hon::commands::Ctx;
use hon::commands::track::Choice;
use hon::config::{Reader, Setting};
use hon_core::db::{LibraryEntry, Series, resume_page};
use hon_core::download::Format;
use hon_core::model::{ChapterRef, SourceId};
use hon_core::search::TitleGroup;
use iced::widget::{
    Column, Row, button, center, column, container, grid, image, mouse_area, opaque, pick_list,
    row, scrollable, space, stack, text, text_input, toggler, tooltip,
};
use iced::{Alignment, Color, ContentFit, Element, Length, Padding};

use crate::covers::Cover;
use crate::downloads::{Msg as DownloadMsg, State as DownloadState};
use crate::settings::{Backdrop, Fit, Mode, Sort, View};
use crate::theme::{self, Palette, colors, icon};
use crate::tracking::Msg as TrackingMsg;
use crate::{App, Folder, Item, LocalItem, Message, Pref, SEARCH_INPUT, Screen, SeriesView, Shelf};

/// Chapters the Download menu on a series' page queues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Batch {
    /// The next this many unread chapters, from where reading is.
    Next(usize),
    Unread,
    All,
}

impl Batch {
    const MENU: [Batch; 5] = [
        Batch::Next(1),
        Batch::Next(5),
        Batch::Next(10),
        Batch::Unread,
        Batch::All,
    ];
}

impl std::fmt::Display for Batch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Batch::Next(1) => write!(f, "Next chapter"),
            Batch::Next(n) => write!(f, "Next {n} chapters"),
            Batch::Unread => write!(f, "Unread chapters"),
            Batch::All => write!(f, "All chapters"),
        }
    }
}

/// A source in the series' source picker.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceChoice(pub SourceId);

impl std::fmt::Display for SourceChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.name())
    }
}

const CONTENT_MAX: f32 = 1360.0;
const SIDEBAR_W: f32 = 244.0;
const CARD_W: f32 = 172.0;
/// Covers are drawn at AniList's 1:1.42 ratio.
const COVER_RATIO: f32 = 1.42;
const HERO_H: f32 = 430.0;
/// How tall the band under a header's artwork is, over glass.
const GLASS_BLEND: f32 = 90.0;
/// Room for the window buttons, which sit over the content on macOS.
const TITLEBAR: f32 = if cfg!(target_os = "macos") { 30.0 } else { 0.0 };
/// How much of a description shows before "More".
const SYNOPSIS: usize = 360;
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
const SHORTCUTS: &[(&str, &str)] = &[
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
    (TAB_CLOSE, "Close the tab"),
    (TAB_PICK, "Show the library, or a tab"),
    ("Ctrl+Tab", "Next tab"),
    ("?", "These shortcuts"),
    ("Esc, mouse back", "Back"),
    ("Mouse forward", "Forward again, after Back"),
];

pub fn failed_to_start(error: &str) -> Element<'_, Message> {
    center(
        column![
            text("hon couldn't start").font(theme::BLACK).size(30),
            text(error).size(14).color(colors().muted),
        ]
        .spacing(10)
        .max_width(560),
    )
    .into()
}

pub fn no_sources<'a>() -> Element<'a, Message> {
    let add = button(
        row![
            icon(icon::PUZZLE, 15.0),
            text("Add a source repo").font(theme::BOLD).size(15)
        ]
        .spacing(9)
        .align_y(Alignment::Center),
    )
    .on_press(Message::Nav(Screen::Sources))
    .padding([12, 26])
    .style(theme::primary);
    scroll_page(
        column![
            text("Add a source to start").font(theme::BLACK).size(36),
            text("No sources are installed. Add a repo, then install sources from it.")
                .size(15)
                .color(colors().muted),
            text("Sources come from plugin repos other people maintain. hon shows what they find.")
                .size(13)
                .color(colors().faint),
            container(add).padding([12, 0]),
        ]
        .spacing(12)
        .padding([60, 0]),
    )
}

/// A screen built elsewhere, at the readable width and scrolling.
pub fn page(content: Element<'_, Message>) -> Element<'_, Message> {
    scroll_page(content)
}

/// A hint that shows when the pointer rests on `content`.
pub fn tip<'a>(
    content: impl Into<Element<'a, Message>>,
    label: &'a str,
    position: tooltip::Position,
) -> Element<'a, Message> {
    tooltip(
        content,
        container(text(label).size(12)).padding([5, 9]),
        position,
    )
    .gap(6)
    .delay(Duration::from_millis(350))
    .style(theme::tooltip)
    .into()
}

/// A series about to be read: its cover on the reader's backdrop while the sources say
/// which chapters there are, in place of the chapter list it would flash past.
pub fn opening<'a>(app: &'a App, tab: &'a crate::Tab) -> Element<'a, Message> {
    let c = colors();
    let title = &tab.series.series.title;
    let back = button(text("Show chapters").font(theme::SEMI).size(13))
        .on_press(Message::ShowChapters)
        .padding([7, 14])
        .style(theme::ghost);
    container(
        column![
            container(cover(app, title, 132.0.into(), 188.0.into(), 40.0, 10.0))
                .style(theme::shadow(10.0)),
            text(title.as_str())
                .font(theme::HEAVY)
                .size(22)
                .align_x(Alignment::Center),
            text("Finding the chapter on your sources…")
                .size(14)
                .color(c.muted),
            back,
        ]
        .spacing(14)
        .max_width(520)
        .align_x(Alignment::Center),
    )
    .center(Length::Fill)
    .style(theme::page)
    .into()
}

/// The sidebar and top bar around a screen.
pub fn shell<'a>(app: &'a App, main: Element<'a, Message>) -> Element<'a, Message> {
    // The top bar shares the sidebar's color, framing the page in one piece.
    let bar = container(topbar(app))
        .width(Length::Fill)
        .style(theme::sidebar);
    let page = container(main)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::page);
    row![sidebar(app), column![bar, page]].into()
}

/// The tabs along the window's top: the library, then each open series.
pub fn tab_strip(app: &App) -> Element<'_, Message> {
    let tab = |content: Element<'static, Message>, on: bool, msg: Message| {
        button(content)
            .on_press(msg)
            .padding([7, 12])
            .style(theme::nav(on))
    };
    let library = tab(
        row![
            icon(icon::LIBRARY, 14.0),
            text("Library").font(theme::SEMI).size(13)
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
        // A series page open counts as the library's, not a tab of its own.
        !app.tab().is_some_and(crate::Tab::reading),
        Message::SelectTab(None),
    );
    let mut strip = Row::new()
        .push(library)
        .spacing(4)
        .align_y(Alignment::Center);
    for (i, t) in app.tabs().iter().enumerate().filter(|(_, t)| t.reading()) {
        let title = &t.series.series.title;
        let label = match &t.reader {
            Some(reader) => format!("{title} · Ch {}", reader.chapter().number),
            None => title.clone(),
        };
        let on = app.active() == Some(i);
        let close =
            button(icon(icon::CLOSE, 11.0).color(if on { colors().text } else { colors().faint }))
                .on_press(Message::CloseTab(i))
                .padding(3)
                .style(theme::round_icon(false));
        let body = button(
            row![
                cover(app, title, 14.0.into(), 20.0.into(), 8.0, 3.0),
                // Clipped, so a long title stops short of the close button.
                container(
                    text(label)
                        .font(theme::SEMI)
                        .size(13)
                        .color(if on { colors().text } else { colors().muted })
                        .wrapping(text::Wrapping::None),
                )
                .width(Length::Fill)
                .clip(true),
                close,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .on_press(Message::SelectTab(Some(i)))
        .padding([5, 8])
        .width(Length::Fixed(220.0))
        .clip(true)
        .style(theme::nav(on));
        strip = strip.push(mouse_area(body).on_middle_press(Message::CloseTab(i)));
    }
    let bar = container(
        scrollable(strip).direction(scrollable::Direction::Horizontal(
            scrollable::Scrollbar::new().width(0).scroller_width(0),
        )),
    )
    .padding(Padding {
        top: 6.0,
        right: 12.0,
        bottom: 6.0,
        // Clear of the window buttons on macOS.
        left: if cfg!(target_os = "macos") {
            84.0
        } else {
            12.0
        },
    })
    .width(Length::Fill)
    .style(theme::sidebar);
    mouse_area(bar).on_press(Message::Drag).into()
}

fn topbar(app: &App) -> Element<'_, Message> {
    let input = text_input("Search manga", &app.query)
        .id(SEARCH_INPUT)
        .on_input(Message::Query)
        .on_submit(Message::Search)
        .icon(text_input::Icon {
            font: theme::ICONS,
            code_point: icon::SEARCH,
            size: Some(15.0.into()),
            spacing: 10.0,
            side: text_input::Side::Left,
        })
        .size(14)
        .width(380)
        .style(theme::search);
    let input = theme::clearable(input, !app.query.is_empty(), Message::ClearSearch);
    let help = button(icon(icon::KEYBOARD, 17.0))
        .on_press(Message::Help)
        .padding(9)
        .style(theme::bar_icon);
    let bar = row![
        input,
        space().width(Length::Fill),
        tip(help, "Keyboard shortcuts", tooltip::Position::Bottom),
    ]
    .align_y(Alignment::Center)
    .padding(Padding {
        top: 14.0,
        right: 28.0,
        bottom: 12.0,
        left: 36.0,
    });
    mouse_area(container(bar).width(Length::Fill))
        .on_press(Message::Drag)
        .into()
}

fn sidebar<'a>(app: &'a App) -> Element<'a, Message> {
    let current = match (app.series(), app.screen) {
        (Some(_), _) => None,
        (None, Screen::Library(_)) => Some(Screen::Library(Shelf::All)),
        (None, screen) => Some(screen),
    };
    let item = |glyph: char, label: &'a str, screen: Screen, count: usize| {
        let active = current == Some(screen);
        let mut line = row![
            icon(glyph, 18.0).color(if active {
                colors().accent
            } else {
                colors().muted
            }),
            text(label).font(theme::SEMI).size(14).width(Length::Fill),
        ]
        .spacing(14)
        .align_y(Alignment::Center);
        if count > 0 {
            line = line.push(count_badge(count));
        }
        button(line)
            .on_press(Message::Nav(screen))
            .width(Length::Fill)
            .padding([10, 14])
            .style(theme::nav(active))
    };
    let brand = mouse_area(
        container(text("hon").font(theme::BLACK).size(26))
            .padding(Padding {
                // The tab strip clears the window buttons when it shows.
                top: if app.tab_strip_shown() { 0.0 } else { TITLEBAR } + 18.0,
                right: 14.0,
                bottom: 6.0,
                left: 14.0,
            })
            .width(Length::Fill),
    )
    .on_press(Message::Drag);
    let mut nav = column![
        item(icon::HOME, "Home", Screen::Home, 0),
        item(icon::COMPASS, "Discover", Screen::Discover, 0),
        item(icon::LIBRARY, "Library", Screen::Library(Shelf::All), 0),
        item(icon::BELL, "Updates", Screen::Updates, app.unseen),
        item(icon::HISTORY, "History", Screen::History, 0),
    ]
    .spacing(2);
    if !app.downloads.is_empty() {
        let count = app.downloads.pending();
        nav = nav.push(item(icon::DOWNLOAD, "Downloads", Screen::Downloads, count));
    }
    nav = nav.push(item(icon::PUZZLE, "Sources", Screen::Sources, 0));

    let body = column![nav].spacing(22);
    let settings = button(
        row![
            icon(icon::SETTINGS, 18.0).color(if current == Some(Screen::Settings) {
                colors().accent
            } else {
                colors().muted
            }),
            text("Settings").font(theme::SEMI).size(14),
        ]
        .spacing(14)
        .align_y(Alignment::Center),
    )
    .on_press(Message::Nav(Screen::Settings))
    .width(Length::Fill)
    .padding([10, 14])
    .style(theme::nav(current == Some(Screen::Settings)));
    container(
        column![
            brand,
            scrollable(body.padding([10, 10]))
                .style(theme::scroll)
                .height(Length::Fill),
            container(settings).padding([10, 10]),
        ]
        .height(Length::Fill),
    )
    .width(SIDEBAR_W)
    .height(Length::Fill)
    .style(theme::sidebar)
    .into()
}

/// A count on the accent, as the sidebar and covers show unread and new chapters.
fn count_badge<'a>(n: usize) -> Element<'a, Message> {
    container(
        text(n.to_string())
            .font(theme::BOLD)
            .size(11)
            .color(colors().on_accent),
    )
    .padding([2, 7])
    .style(theme::fill(colors().accent, 100.0))
    .into()
}

/// The screen, with any notes over its bottom edge.
pub fn with_notes<'a>(screen: Element<'a, Message>, notes: &'a [String]) -> Element<'a, Message> {
    if notes.is_empty() {
        return screen;
    }
    let toast = container(
        row![
            text(notes.join("\n")).size(13).width(Length::Fill),
            button(text("Dismiss").font(theme::SEMI).size(12))
                .on_press(Message::Dismiss)
                .padding([5, 12])
                .style(theme::ghost),
        ]
        .spacing(14)
        .align_y(Alignment::Center),
    )
    .padding([12, 16])
    .max_width(640)
    .style(theme::floating);
    let overlay = container(toast)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::End)
        .padding(24);
    stack![screen, overlay].into()
}

/// The keyboard shortcuts over the screen.
pub fn help(screen: Element<'_, Message>) -> Element<'_, Message> {
    let card = container(
        column![
            row![
                text("Keyboard shortcuts")
                    .font(theme::HEAVY)
                    .size(22)
                    .width(Length::Fill),
                button(icon(icon::CLOSE, 16.0))
                    .on_press(Message::Help)
                    .padding(8)
                    .style(theme::round_icon(false)),
            ]
            .align_y(Alignment::Center),
            shortcut_table(),
        ]
        .spacing(18),
    )
    .padding(28)
    .max_width(560)
    .style(theme::floating);
    let scrim = mouse_area(
        container(opaque(card))
            .center(Length::Fill)
            .style(theme::fill(theme::alpha(theme::colors().deep, 0.78), 0.0)),
    )
    .on_press(Message::Help);
    stack![screen, opaque(scrim)].into()
}

fn shortcut_table<'a>() -> Element<'a, Message> {
    let mut rows = Column::new().spacing(10);
    for (keys, what) in SHORTCUTS {
        rows = rows.push(
            row![
                text(*keys).font(theme::BOLD).size(13).width(180),
                text(*what).size(13).color(colors().muted),
            ]
            .spacing(16),
        );
    }
    rows.into()
}

/// Keeps content to a readable width, centered, scrolling.
fn scroll_page<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    scrollable(container(padded(content)).center_x(Length::Fill))
        .height(Length::Fill)
        .width(Length::Fill)
        .style(theme::scroll)
        .into()
}

fn padded<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .max_width(CONTENT_MAX)
        .width(Length::Fill)
        .padding(Padding {
            top: 12.0,
            right: 36.0,
            bottom: 72.0,
            left: 36.0,
        })
        .into()
}

/// A header over the series' artwork (its banner, else its cover blurred, else its
/// color), fading into the background below. `content` sits along its bottom.
fn backdrop<'a>(app: &'a App, title: &str, content: Element<'a, Message>) -> Element<'a, Message> {
    let art = app.cover(title);
    let picture = |handle: image::Handle, opacity: f32| -> Element<'a, Message> {
        image(handle)
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Cover)
            .opacity(opacity)
            .into()
    };
    let wash: Element<'a, Message> = match art {
        Some(Cover {
            banner: Some(banner),
            ..
        }) => picture(banner.clone(), 0.95),
        Some(Cover {
            backdrop: Some(soft),
            color,
            ..
        }) => stack![
            picture(soft.clone(), 1.0),
            container(space())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(theme::fill(theme::alpha(theme::deep(*color), 0.55), 0.0)),
        ]
        .into(),
        _ => container(space())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::wash(art.and_then(|c| c.color)))
            .into(),
    };
    let fade = |style: fn(&iced::Theme) -> container::Style| {
        container(space())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(style)
    };
    let content = container(
        container(content)
            .max_width(CONTENT_MAX)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(Padding {
                top: 18.0,
                right: 36.0,
                bottom: 30.0,
                left: 36.0,
            }),
    )
    .center_x(Length::Fill)
    .height(Length::Fill);
    let art = stack![wash, fade(theme::fade_side), fade(theme::fade_down)];
    // Artwork can't fade to see-through, so over glass it stops short and a band below
    // takes its solid edge down to the page's tint.
    let art: Element<'a, Message> = if theme::glass() {
        column![
            container(art).height(Length::Fill),
            container(space())
                .width(Length::Fill)
                .height(GLASS_BLEND)
                .style(theme::fade_out),
        ]
        .into()
    } else {
        art.into()
    };
    container(stack![art, content])
        .width(Length::Fill)
        .height(HERO_H)
        .clip(true)
        .into()
}

fn heading<'a>(glyph: Option<char>, label: &'a str) -> Row<'a, Message> {
    let mut line = Row::new().spacing(10).align_y(Alignment::Center);
    if let Some(glyph) = glyph {
        line = line.push(icon(glyph, 19.0).color(colors().accent));
    }
    line.push(text(label).font(theme::HEAVY).size(22))
}

pub fn home(app: &App) -> Element<'_, Message> {
    let Some((first, rest)) = app.library.split_first() else {
        return discover(app);
    };
    let mut body = Column::new().spacing(44);
    let reading: Vec<&LibraryEntry> = rest
        .iter()
        .filter(|e| !e.progress.read && e.progress.last_page.is_some())
        .collect();
    if !reading.is_empty() {
        let tiles: Vec<Element<'_, Message>> =
            reading.into_iter().take(6).map(|e| tile(app, e)).collect();
        body = body.push(
            column![
                heading(None, "Jump back in"),
                grid(tiles)
                    .fluid(340)
                    .spacing(14)
                    .height(grid::Sizing::EvenlyDistribute(Length::Shrink)),
            ]
            .spacing(16),
        );
    }
    if !app.trending.is_empty() {
        body = body.push(trending_row(app));
    }
    let more = rest.len() > 12;
    // `app.library` is everything read, in the library or not: History's list.
    let mut header = heading(None, "Recently read").width(Length::Fill);
    if more {
        header = header.push(
            button(text("Show all").font(theme::SEMI).size(13))
                .on_press(Message::Nav(Screen::History))
                .padding([6, 12])
                .style(theme::ghost),
        );
    }
    let cards = app
        .library
        .iter()
        .take(12)
        .map(|e| entry_card(app, e))
        .collect();
    body = body.push(column![header, cover_grid(cards)].spacing(16));
    scrollable(column![
        hero(app, first),
        container(padded(body)).center_x(Length::Fill)
    ])
    .height(Length::Fill)
    .style(theme::scroll)
    .into()
}

fn hero<'a>(app: &'a App, e: &'a LibraryEntry) -> Element<'a, Message> {
    let title = &e.series.title;
    let color = theme::vivid(cover_color(app, title));
    let where_ = match (e.progress.read, e.progress.last_page, e.progress.page_count) {
        (true, ..) => format!("You finished chapter {}", e.chapter),
        (false, Some(p), Some(n)) => format!("Chapter {}, page {} of {n}", e.chapter, p + 1),
        _ => format!("Chapter {}", e.chapter),
    };
    let mut when = format!("Last read {}", relative(e.progress.updated_at));
    if let Some(source) = &e.progress.source {
        when += &format!(" on {}", source_name(app, source));
    }
    let mut info = column![
        row![
            icon(icon::BOOK, 15.0).color(colors().accent),
            text("Continue reading")
                .font(theme::BOLD)
                .size(13)
                .color(colors().accent),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        text(title).font(theme::BLACK).size(52).line_height(1.02),
        text(where_).font(theme::SEMI).size(17),
    ]
    .spacing(10)
    .max_width(760);
    if let (false, Some(p), Some(n)) =
        (e.progress.read, e.progress.last_page, e.progress.page_count)
    {
        info = info.push(container(meter(p + 1, n, color, 5.0)).max_width(360));
    }
    info = info.push(text(when).size(13).color(colors().muted));
    let actions = row![
        button(
            row![
                icon(icon::PLAY, 15.0),
                text("Continue").font(theme::BOLD).size(15)
            ]
            .spacing(9)
            .align_y(Alignment::Center)
        )
        .on_press(Message::OpenEntry {
            id: e.series.id,
            read: true
        })
        .padding([12, 26])
        .style(theme::primary),
        button(text("Chapters").font(theme::BOLD).size(15))
            .on_press(Message::OpenEntry {
                id: e.series.id,
                read: false
            })
            .padding([12, 22])
            .style(theme::secondary),
        library_button(app, e.series.id),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    let content = column![
        space().height(Length::Fill),
        row![
            container(cover(
                app,
                title,
                168.0.into(),
                (168.0 * COVER_RATIO).into(),
                56.0,
                10.0
            ))
            .style(theme::shadow(10.0)),
            column![info, actions].spacing(22).width(Length::Fill),
        ]
        .spacing(32)
        .align_y(Alignment::End),
    ]
    .height(Length::Fill)
    .into();
    backdrop(app, title, content)
}

/// Adds the series to the library, as Mihon's button does, or takes it out when it's in.
fn library_button(app: &App, id: i64) -> Element<'_, Message> {
    let on = app.in_library(id);
    let label = row![
        icon(icon::LIBRARY, 16.0),
        text(if on { "In library" } else { "Add to library" })
            .font(theme::BOLD)
            .size(15),
    ]
    .spacing(9)
    .align_y(Alignment::Center);
    let button = button(label)
        .on_press(Message::ToggleLibrary(id))
        .padding([12, 22])
        .style(move |theme, status| {
            if on {
                theme::round_icon(true)(theme, status)
            } else {
                theme::secondary(theme, status)
            }
        });
    if on {
        tip(button, "Remove from library", tooltip::Position::Top)
    } else {
        button.into()
    }
}

/// A wide card for a series in progress: cover, where reading is, and a meter.
fn tile<'a>(app: &'a App, e: &'a LibraryEntry) -> Element<'a, Message> {
    let title = &e.series.title;
    let color = theme::vivid(cover_color(app, title));
    let mut words = column![
        text(title)
            .font(theme::BOLD)
            .size(15)
            .wrapping(text::Wrapping::None),
        text(entry_status(e)).size(12).color(colors().muted),
    ]
    .spacing(3)
    .width(Length::Fill);
    if let Some((done, total)) = entry_progress(e) {
        words = words
            .push(space().height(6))
            .push(meter(done, total, color, 4.0));
    }
    let play = container(icon(icon::PLAY, 15.0).color(theme::colors().on_accent))
        .center(38)
        .style(theme::fill(colors().accent, 100.0));
    button(
        row![
            cover(
                app,
                title,
                56.0.into(),
                (56.0 * COVER_RATIO).into(),
                20.0,
                6.0
            ),
            words,
            play
        ]
        .spacing(14)
        .align_y(Alignment::Center),
    )
    .on_press(Message::OpenEntry {
        id: e.series.id,
        read: true,
    })
    .padding(12)
    .width(Length::Fill)
    .clip(true)
    .style(theme::tile)
    .into()
}

fn trending_row(app: &App) -> Element<'_, Message> {
    let cards = app.trending.iter().take(16).map(|t| {
        container(card(
            app,
            &t.title,
            trend_note(app, &t.title),
            None,
            Message::SearchFor(t.title.clone()),
            None,
        ))
        .width(CARD_W + 16.0)
        .height(card_height())
        .into()
    });
    let rail = scrollable::Scrollbar::new().width(4).scroller_width(4);
    column![
        heading(Some(icon::FLAME), "Trending now")
            .width(Length::Fill)
            .push(
                button(text("Show all").font(theme::SEMI).size(13))
                    .on_press(Message::Nav(Screen::Discover))
                    .padding([6, 12])
                    .style(theme::ghost)
            ),
        scrollable(
            Row::with_children(cards)
                .spacing(4)
                .padding(Padding::default().bottom(14))
        )
        .direction(scrollable::Direction::Horizontal(rail))
        .style(theme::scroll),
    ]
    .spacing(12)
    .into()
}

/// A trending title's genres, as the line under its name.
fn trend_note(app: &App, title: &str) -> String {
    app.cover(title)
        .map(|c| {
            c.info
                .genres
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

pub fn discover(app: &App) -> Element<'_, Message> {
    let mut col = Column::new().spacing(18);
    let searched = app.searching || app.outcome.is_some();
    if !searched {
        col = col.push(
            column![
                text("Discover").font(theme::BLACK).size(38),
                text("What people are reading this week. Pick one to find it on your sources.")
                    .size(14)
                    .color(colors().muted),
            ]
            .spacing(4),
        );
        if app.trending.is_empty() {
            let hint = if app.prefs.covers {
                "Search for a title above to find it on your sources."
            } else {
                "Trending needs AniList, which is off in Settings. Search above still works."
            };
            return scroll_page(col.push(text(hint).size(14).color(colors().faint)));
        }
        let cards = app
            .trending
            .iter()
            .map(|t| {
                card(
                    app,
                    &t.title,
                    trend_note(app, &t.title),
                    None,
                    Message::SearchFor(t.title.clone()),
                    None,
                )
            })
            .collect();
        return scroll_page(col.push(space().height(6)).push(cover_grid(cards)));
    }
    let query = app.query.trim();
    let title = if app.searching {
        format!("Searching for \u{201c}{query}\u{201d}")
    } else {
        format!("Results for \u{201c}{query}\u{201d}")
    };
    col = col.push(
        row![
            text(title).font(theme::BLACK).size(34).width(Length::Fill),
            button(text("Clear").font(theme::SEMI).size(13))
                .on_press(Message::ClearSearch)
                .padding([7, 14])
                .style(theme::tab(false)),
        ]
        .align_y(Alignment::Center),
    );
    let Some(outcome) = &app.outcome else {
        return scroll_page(col.push(text("Asking your sources").size(14).color(colors().muted)));
    };
    for (source, error) in &outcome.failures {
        col = col.push(
            text(format!("{} didn't answer: {error}", source.name()))
                .size(12)
                .color(colors().faint),
        );
    }
    if outcome.groups.is_empty() {
        if !app.searching {
            col = col.push(
                text("No source has a title like that. Try another spelling, or fewer words.")
                    .size(15)
                    .color(colors().muted),
            );
        }
        return scroll_page(col);
    }
    let cards = outcome
        .groups
        .iter()
        .enumerate()
        .map(|(i, g)| result_card(app, g, i))
        .collect();
    scroll_page(col.push(cover_grid(cards)))
}

fn result_card<'a>(app: &'a App, g: &'a TitleGroup, i: usize) -> Element<'a, Message> {
    let names: Vec<&str> = g.sources.iter().map(|s| s.manga.source.name()).collect();
    let chapters = match g.sources.first().and_then(|s| s.latest) {
        Some(latest) => format!("Up to chapter {latest} on {}", names.join(", ")),
        None => format!("No chapters on {}", names.join(", ")),
    };
    card(app, &g.title, chapters, None, Message::OpenResult(i), None)
}

pub fn library(app: &App, shelf: Shelf) -> Element<'_, Message> {
    let entries = app.shelf(shelf);
    let empty = match shelf {
        _ if !app.library_search().trim().is_empty() => "Nothing here matches the search.",
        Shelf::All => "Add a series with Add to library on its page to keep it here.",
        Shelf::Reading => "Nothing half read. Every chapter you opened, you finished.",
        Shelf::Local => "Add a folder of comics in Settings. Downloaded chapters show up here too.",
    };
    let tab = |label: &'static str, to: Shelf| {
        let n = app.shelf(to).len();
        button(text(format!("{label}  {n}")).font(theme::SEMI).size(13))
            .on_press(Message::Nav(Screen::Library(to)))
            .padding([8, 16])
            .style(theme::tab(shelf == to))
    };
    let sort = app.prefs.sort;
    let view = app.prefs.view;
    let sorts = segmented(vec![
        seg_text(
            "Recent",
            sort == Sort::Recent,
            Message::Pref(Pref::Sort(Sort::Recent)),
        ),
        seg_text(
            "A to Z",
            sort == Sort::Title,
            Message::Pref(Pref::Sort(Sort::Title)),
        ),
        seg_text(
            "Most read",
            sort == Sort::Progress,
            Message::Pref(Pref::Sort(Sort::Progress)),
        ),
    ]);
    let views = segmented(vec![
        seg_icon(
            icon::GRID,
            view == View::Covers,
            Message::Pref(Pref::View(View::Covers)),
        ),
        seg_icon(
            icon::LIST,
            view == View::List,
            Message::Pref(Pref::View(View::List)),
        ),
    ]);
    let mut toolbar = row![
        tab("All", Shelf::All),
        tab("Reading", Shelf::Reading),
        tab("Downloaded", Shelf::Local),
        space().width(Length::Fill),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if shelf == Shelf::Local {
        let rescan = button(icon(icon::REFRESH, 15.0))
            .on_press(Message::Rescan)
            .padding([7, 10])
            .style(theme::round_icon(false));
        toolbar = toolbar.push(tip(
            rescan,
            "Read the folders again",
            tooltip::Position::Bottom,
        ));
    } else {
        toolbar = toolbar.push(sorts);
    }
    let toolbar = toolbar.push(views);
    let body: Element<'_, Message> = if entries.is_empty() {
        container(text(empty).size(15).color(colors().muted))
            .padding([40, 0])
            .into()
    } else if view == View::List {
        list_rows(app, entries)
    } else {
        cover_grid(
            entries
                .into_iter()
                .map(|item| match item {
                    Item::Entry(e) => entry_card(app, e),
                    Item::Saved(s) => saved_card(app, s),
                    Item::Local(l) => local_card(app, l),
                })
                .collect(),
        )
    };
    let search = text_input("Search your library", app.library_search())
        .on_input(Message::LibrarySearch)
        .icon(text_input::Icon {
            font: theme::ICONS,
            code_point: icon::SEARCH,
            size: Some(15.0.into()),
            spacing: 10.0,
            side: text_input::Side::Left,
        })
        .size(14)
        .width(320)
        .style(theme::search);
    let search = theme::clearable(
        search,
        !app.library_search().is_empty(),
        Message::LibrarySearch(String::new()),
    );
    scroll_page(
        column![
            row![
                text("Library")
                    .font(theme::BLACK)
                    .size(38)
                    .width(Length::Fill),
                search
            ]
            .align_y(Alignment::Center),
            toolbar,
            space().height(4),
            body
        ]
        .spacing(18),
    )
}

/// A segmented control out of `segments`.
fn segmented<'a>(segments: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    container(Row::with_children(segments).spacing(2))
        .padding(3)
        .style(theme::segments)
        .into()
}

fn seg_text<'a>(label: &'a str, on: bool, msg: Message) -> Element<'a, Message> {
    button(text(label).font(theme::SEMI).size(12))
        .on_press(msg)
        .padding([6, 12])
        .style(theme::segment(on))
        .into()
}

fn seg_icon<'a>(glyph: char, on: bool, msg: Message) -> Element<'a, Message> {
    button(icon(glyph, 15.0))
        .on_press(msg)
        .padding([6, 10])
        .style(theme::segment(on))
        .into()
}

fn list_rows<'a>(app: &'a App, items: Vec<Item<'a>>) -> Element<'a, Message> {
    let mut rows = Column::new().spacing(2);
    for item in items {
        let e = match item {
            Item::Entry(e) => e,
            Item::Saved(s) => {
                rows = rows.push(saved_row(app, s));
                continue;
            }
            Item::Local(l) => {
                rows = rows.push(local_row(app, l));
                continue;
            }
        };
        let title = &e.series.title;
        let color = theme::vivid(cover_color(app, title));
        let progress: Element<'a, Message> = match entry_progress(e) {
            Some((done, total)) => container(meter(done, total, color, 4.0)).width(150).into(),
            None => space().width(150).into(),
        };
        let line = row![
            cover(
                app,
                title,
                46.0.into(),
                (46.0 * COVER_RATIO).into(),
                16.0,
                5.0
            ),
            column![
                text(title).font(theme::BOLD).size(16),
                text(entry_status(e)).size(12).color(colors().muted),
            ]
            .spacing(3)
            .width(Length::Fill),
            progress,
            text(match app.unread.get(&e.series.id) {
                Some(&n) if n > 0 => format!("{n} unread"),
                _ => format!("{} read", e.read),
            })
            .size(12)
            .color(colors().muted)
            .width(80),
            text(relative(e.progress.updated_at))
                .size(12)
                .color(colors().faint)
                .width(110),
        ]
        .spacing(18)
        .align_y(Alignment::Center);
        rows = rows.push(
            button(line)
                .on_press(Message::OpenEntry {
                    id: e.series.id,
                    read: false,
                })
                .width(Length::Fill)
                .padding([8, 12])
                .clip(true)
                .style(theme::row),
        );
    }
    rows.into()
}

/// A library series never read, as a list row.
fn saved_row<'a>(app: &'a App, s: &'a Series) -> Element<'a, Message> {
    let line = row![
        cover(
            app,
            &s.title,
            46.0.into(),
            (46.0 * COVER_RATIO).into(),
            16.0,
            5.0
        ),
        column![
            text(&s.title).font(theme::BOLD).size(16),
            text("Not started").size(12).color(colors().muted),
        ]
        .spacing(3)
        .width(Length::Fill),
    ]
    .spacing(18)
    .align_y(Alignment::Center);
    button(line)
        .on_press(Message::OpenEntry {
            id: s.id,
            read: false,
        })
        .width(Length::Fill)
        .padding([8, 12])
        .clip(true)
        .style(theme::row)
        .into()
}

/// A library series never read, as a card.
fn saved_card<'a>(app: &'a App, s: &'a Series) -> Element<'a, Message> {
    card(
        app,
        &s.title,
        "Not started".into(),
        None,
        Message::OpenEntry {
            id: s.id,
            read: false,
        },
        app.unread.get(&s.id).copied(),
    )
}

/// A series on disk that was never opened, as a list row.
fn local_row<'a>(app: &'a App, l: &'a LocalItem) -> Element<'a, Message> {
    let title = &l.series.title;
    let line = row![
        cover(
            app,
            title,
            46.0.into(),
            (46.0 * COVER_RATIO).into(),
            16.0,
            5.0
        ),
        column![
            text(title).font(theme::BOLD).size(16),
            text(chapter_count(l.series.chapters.len()))
                .size(12)
                .color(colors().muted),
        ]
        .spacing(3)
        .width(Length::Fill),
        text(hon::config::collapse_home(&l.series.path))
            .size(12)
            .color(colors().faint)
            .wrapping(text::Wrapping::None),
    ]
    .spacing(18)
    .align_y(Alignment::Center);
    button(line)
        .on_press(Message::OpenLocal(l.series.path.clone()))
        .width(Length::Fill)
        .padding([8, 12])
        .clip(true)
        .style(theme::row)
        .into()
}

fn local_card<'a>(app: &'a App, l: &'a LocalItem) -> Element<'a, Message> {
    card(
        app,
        &l.series.title,
        chapter_count(l.series.chapters.len()),
        None,
        Message::OpenLocal(l.series.path.clone()),
        l.id.and_then(|id| app.unread.get(&id).copied()),
    )
}

fn chapter_count(n: usize) -> String {
    match n {
        1 => "1 chapter".into(),
        n => format!("{n} chapters"),
    }
}

fn card_height() -> f32 {
    CARD_W * COVER_RATIO + 78.0
}

fn cover_grid(cards: Vec<Element<'_, Message>>) -> Element<'_, Message> {
    grid(cards)
        .fluid(CARD_W + 16.0)
        .spacing(4)
        .height(grid::aspect_ratio(CARD_W + 16.0, card_height()))
        .into()
}

fn entry_card<'a>(app: &'a App, e: &'a LibraryEntry) -> Element<'a, Message> {
    card(
        app,
        &e.series.title,
        entry_status(e),
        entry_progress(e),
        Message::OpenEntry {
            id: e.series.id,
            read: false,
        },
        app.unread.get(&e.series.id).copied(),
    )
}

/// How far into its chapter a library series is.
fn entry_progress(e: &LibraryEntry) -> Option<(u32, u32)> {
    match (e.progress.read, e.progress.last_page, e.progress.page_count) {
        (false, Some(p), Some(n)) => Some((p + 1, n)),
        _ => None,
    }
}

/// A cover with the series' name and a line about it, and a meter under the cover when a
/// chapter is in progress.
fn card<'a>(
    app: &'a App,
    title: &'a str,
    note: String,
    progress: Option<(u32, u32)>,
    msg: Message,
    unread: Option<u32>,
) -> Element<'a, Message> {
    let picture = container(cover(app, title, Length::Fill, Length::Fill, 34.0, 8.0))
        .style(theme::shadow(8.0));
    let picture: Element<'a, Message> = match unread.filter(|&n| n > 0) {
        Some(n) => stack![
            picture,
            tip(
                container(count_badge(n as usize)).padding(7),
                "Unread chapters",
                tooltip::Position::Bottom,
            )
        ]
        .into(),
        None => picture.into(),
    };
    let mut body = column![picture].spacing(8);
    let line: Element<'a, Message> = match progress {
        Some((done, total)) => meter(done, total, theme::vivid(cover_color(app, title)), 3.0),
        None => space().height(3).into(),
    };
    body = body.push(line).push(
        column![
            text(title)
                .font(theme::BOLD)
                .size(14)
                .wrapping(text::Wrapping::None),
            text(note)
                .size(12)
                .color(colors().muted)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(3),
    );
    button(body)
        .on_press(msg)
        .padding(8)
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .style(theme::card)
        .into()
}

/// A series' cover, or its initial on its color while there's none.
fn cover<'a>(
    app: &'a App,
    title: &str,
    width: Length,
    height: Length,
    initial: f32,
    radius: f32,
) -> Element<'a, Message> {
    if let Some(handle) = app.cover(title).and_then(|c| c.image.clone()) {
        return image(handle)
            .width(width)
            .height(height)
            .content_fit(ContentFit::Cover)
            .border_radius(radius)
            .into();
    }
    let letter: String = title
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    container(
        text(letter)
            .font(theme::BLACK)
            .size(initial)
            .color(theme::alpha(colors().text, 0.35)),
    )
    .center(Length::Fill)
    .width(width)
    .height(height)
    .style(theme::fill(theme::deep(cover_color(app, title)), radius))
    .into()
}

fn cover_color(app: &App, title: &str) -> Option<Color> {
    app.cover(title).and_then(|c| c.color)
}

/// How far along a chapter or series is, as a line.
fn meter<'a>(done: u32, total: u32, color: Color, height: f32) -> Element<'a, Message> {
    let total = total.max(1);
    let done = done.min(total);
    let portion = |n: u32| Length::FillPortion(n.min(u16::MAX as u32) as u16);
    row![
        container(space())
            .width(portion(done))
            .height(height)
            .style(theme::fill(color, height / 2.0)),
        container(space())
            .width(portion(total - done))
            .height(height)
            .style(theme::fill(theme::alpha(colors().text, 0.14), height / 2.0)),
    ]
    .spacing(if done > 0 && done < total { 3 } else { 0 })
    .into()
}

fn entry_status(e: &LibraryEntry) -> String {
    match (e.progress.read, e.progress.last_page, e.progress.page_count) {
        (true, ..) => format!("Read chapter {}", e.chapter),
        (false, Some(p), Some(n)) => format!("Chapter {}, page {} of {n}", e.chapter, p + 1),
        _ => format!("Chapter {}", e.chapter),
    }
}

fn source_name(app: &App, slug: &str) -> String {
    app.sources
        .iter()
        .map(|s| s.id())
        .find(|id| id.slug() == slug)
        .map(|id| id.name().to_string())
        .unwrap_or_else(|| slug.into())
}

/// Every series read, most recently first, under the day it was last read: whether or not
/// it's in the library, as Mihon's history is.
pub fn history(app: &App) -> Element<'_, Message> {
    let c = colors();
    let mut list = Column::new().spacing(2);
    let mut day = None;
    for e in &app.library {
        let this = day_of(e.progress.updated_at);
        if day.as_ref() != Some(&this) {
            list = list.push(
                container(
                    text(day_label(&this))
                        .font(theme::BOLD)
                        .size(14)
                        .color(c.muted),
                )
                .padding(Padding {
                    top: if day.is_some() { 18.0 } else { 0.0 },
                    bottom: 6.0,
                    left: 12.0,
                    right: 0.0,
                }),
            );
            day = Some(this);
        }
        let title = &e.series.title;
        let resume = button(icon(icon::PLAY, 15.0))
            .on_press(Message::OpenEntry {
                id: e.series.id,
                read: true,
            })
            .padding(10)
            .style(theme::round_icon(false));
        let line = row![
            cover(
                app,
                title,
                46.0.into(),
                (46.0 * COVER_RATIO).into(),
                16.0,
                5.0
            ),
            column![
                text(title).font(theme::BOLD).size(16),
                text(entry_status(e)).size(12).color(c.muted),
            ]
            .spacing(3)
            .width(Length::Fill),
            text(time_of(e.progress.updated_at)).size(12).color(c.faint),
            tip(resume, "Continue reading", tooltip::Position::Left),
        ]
        .spacing(18)
        .align_y(Alignment::Center);
        list = list.push(
            button(line)
                .on_press(Message::OpenEntry {
                    id: e.series.id,
                    read: false,
                })
                .width(Length::Fill)
                .padding([8, 12])
                .clip(true)
                .style(theme::row),
        );
    }
    let body: Element<'_, Message> = if app.library.is_empty() {
        text("Series you read show up here, newest first.")
            .size(15)
            .color(c.muted)
            .into()
    } else {
        list.into()
    };
    scroll_page(column![text("History").font(theme::BLACK).size(38), body].spacing(22))
}

/// The local date of a moment, for grouping history by day.
fn day_of(unix: i64) -> Option<jiff::civil::Date> {
    let zone = jiff::tz::TimeZone::system();
    Some(
        jiff::Timestamp::from_second(unix)
            .ok()?
            .to_zoned_datetime(zone)
            .date(),
    )
}

/// "Today", "Yesterday", "Monday", then "November 24" and, from another year, its year.
fn day_label(day: &Option<jiff::civil::Date>) -> String {
    let Some(day) = day else {
        return "Earlier".into();
    };
    let today = jiff::ZonedDateTime::now().date();
    let ago = (today - *day).get_days();
    match ago {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => day.strftime("%A").to_string(),
        _ if day.year() == today.year() => day.strftime("%B %-d").to_string(),
        _ => day.strftime("%B %-d, %Y").to_string(),
    }
}

/// The local time of day, as 14:05.
fn time_of(unix: i64) -> String {
    let zone = jiff::tz::TimeZone::system();
    jiff::Timestamp::from_second(unix)
        .map(|t| t.to_zoned_datetime(zone).strftime("%H:%M").to_string())
        .unwrap_or_default()
}

/// "today", "yesterday", "3 days ago", "2 weeks ago", else the date.
pub fn relative(unix: i64) -> String {
    relative_to(unix, jiff::Timestamp::now().as_second())
}

fn relative_to(unix: i64, now: i64) -> String {
    let days = (now - unix).max(0) / 86_400;
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=13 => format!("{days} days ago"),
        14..=59 => format!("{} weeks ago", days / 7),
        _ => jiff::Timestamp::from_second(unix)
            .map(|t| format!("on {}", t.strftime("%B %-d, %Y")))
            .unwrap_or_default(),
    }
}

/// Whether a chapter came out recently enough to call new.
fn is_new(published: Option<jiff::Timestamp>) -> bool {
    let Some(at) = published else { return false };
    jiff::Timestamp::now().as_second() - at.as_second() < 21 * 86_400
}

/// A description cut at a word near `SYNOPSIS` characters, and whether anything was cut.
fn synopsis(description: &str) -> (String, bool) {
    if description.chars().count() <= SYNOPSIS {
        return (description.to_string(), false);
    }
    let cut: String = description.chars().take(SYNOPSIS).collect();
    let end = cut.rfind(' ').unwrap_or(cut.len());
    (
        format!("{}…", cut[..end].trim_end_matches([',', '.', ';'])),
        true,
    )
}

fn pill<'a>(label: String, c: Color, solid: bool) -> Element<'a, Message> {
    container(
        text(label)
            .font(theme::SEMI)
            .size(12)
            .wrapping(text::Wrapping::None),
    )
    .padding([4, 9])
    .style(theme::badge(c, solid))
    .into()
}

pub fn series<'a>(app: &'a App, view: &'a SeriesView) -> Element<'a, Message> {
    let title = &view.series.title;
    let art = app.cover(title);
    let color = theme::vivid(cover_color(app, title));
    let chapters = view.chapters();

    let mut facts = Row::new().spacing(8).align_y(Alignment::Center);
    if let Some(info) = art.map(|c| &c.info) {
        if let Some(score) = info.score {
            facts = facts.push(
                container(
                    row![
                        icon(icon::STAR, 12.0),
                        text(format!("{score}%")).font(theme::BOLD).size(12)
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .padding([4, 9])
                .style(theme::badge(colors().accent, true)),
            );
        }
        if let Some(status) = &info.status {
            facts = facts.push(pill(status.clone(), colors().text, false));
        }
        if let Some(year) = info.year {
            facts = facts.push(pill(year.to_string(), colors().text, false));
        }
        for genre in info.genres.iter().take(4) {
            facts = facts.push(pill(genre.clone(), colors().text, false));
        }
    }
    if !view.downloads.is_empty() {
        let count = match view.downloads.len() {
            1 => "1 chapter downloaded".to_string(),
            n => format!("{n} chapters downloaded"),
        };
        facts = facts.push(pill(count, colors().text, false));
    }
    let mut info = column![
        text(title).font(theme::BLACK).size(48).line_height(1.02),
        facts.wrap().vertical_spacing(8)
    ]
    .spacing(14)
    .max_width(820);

    let mut actions = Row::new().spacing(10).align_y(Alignment::Center);
    if let Some((i, page)) = view.resume() {
        let ch = &chapters[i];
        let label = match (page, view.progress.get(&ch.number)) {
            (0, Some(p)) if p.read => format!("Read chapter {} again", ch.number),
            (0, _) if i == 0 && view.progress.is_empty() => "Start reading".to_string(),
            (0, _) => format!("Read chapter {}", ch.number),
            (p, _) => format!("Continue chapter {}, page {}", ch.number, p + 1),
        };
        actions = actions.push(
            button(
                row![
                    icon(icon::PLAY, 15.0),
                    text(label).font(theme::BOLD).size(15)
                ]
                .spacing(9)
                .align_y(Alignment::Center),
            )
            .on_press(Message::Continue)
            .padding([12, 26])
            .style(theme::primary),
        );
    }
    actions = actions.push(library_button(app, view.series.id));
    if let Some(anilist) = anilist_button(app, view) {
        actions = actions.push(anilist);
    }
    if view.group.is_some() {
        actions = actions.push(
            pick_list(Batch::MENU, None::<Batch>, Message::DownloadMany)
                .placeholder("Download")
                .font(theme::BOLD)
                .text_size(15)
                .padding([12, 22])
                .style(theme::action_picker)
                .menu_style(theme::menu),
        );
    }
    if let (Some(group), Some(source)) = (&view.group, &view.source) {
        let choices: Vec<SourceChoice> = group
            .sources
            .iter()
            .map(|s| SourceChoice(s.manga.source.clone()))
            .collect();
        let picker = pick_list(
            choices,
            Some(SourceChoice(source.clone())),
            Message::PickSource,
        )
        .text_size(13)
        .padding([9, 14])
        .style(theme::picker)
        .menu_style(theme::menu);
        // One piece, so a narrow window wraps it whole onto the next line.
        actions = actions.push(
            row![
                space().width(6),
                text("Source").size(13).color(colors().muted),
                picker
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    } else if let Some(e) = &view.failed {
        info = info.push(text(e).size(14).color(colors().muted));
    } else if view.downloads.is_empty() {
        info = info.push(
            text("Finding it on your sources")
                .size(14)
                .color(colors().muted),
        );
    } else {
        info = info.push(
            text("Your downloaded chapters are ready. Finding the rest on your sources.")
                .size(14)
                .color(colors().muted),
        );
    }
    info = info.push(actions.wrap().vertical_spacing(10));

    let back = button(icon(icon::LEFT, 20.0))
        .on_press(Message::Back)
        .padding(9)
        .style(theme::secondary);
    let header = column![
        tip(back, "Back", tooltip::Position::Right),
        space().height(Length::Fill),
        row![
            container(cover(
                app,
                title,
                196.0.into(),
                (196.0 * COVER_RATIO).into(),
                64.0,
                10.0
            ))
            .style(theme::shadow(10.0)),
            info.width(Length::Fill)
        ]
        .spacing(36)
        .align_y(Alignment::End),
    ]
    .height(Length::Fill)
    .into();

    let mut body = Column::new().spacing(34);
    if let Some(description) = art.and_then(|c| c.info.description.as_deref()) {
        let (short, cut) = synopsis(description);
        let shown = if app.more() {
            description.to_string()
        } else {
            short
        };
        let mut about = column![text(shown).size(15).line_height(1.55).color(theme::mix(
            colors().text,
            colors().muted,
            0.45
        ))]
        .spacing(6)
        .max_width(820);
        if cut {
            about = about.push(
                button(
                    text(if app.more() { "Show less" } else { "Show more" })
                        .font(theme::BOLD)
                        .size(13),
                )
                .on_press(Message::More)
                .padding([4, 0])
                .style(theme::ghost),
            );
        }
        body = body.push(about);
    }
    let marks = app.bookmarks(view.series.id);
    if !marks.is_empty() && !chapters.is_empty() {
        let chips = marks.iter().map(|mark| {
            let index = chapters
                .iter()
                .position(|c| c.number.to_string() == mark.chapter);
            button(
                row![
                    icon(icon::BOOKMARKED, 14.0).color(color),
                    text(format!("Chapter {}, page {}", mark.chapter, mark.page + 1))
                        .font(theme::SEMI)
                        .size(13),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .on_press_maybe(index.map(|i| Message::Read(i, mark.page)))
            .padding([8, 14])
            .style(theme::tab(false))
            .into()
        });
        body = body.push(
            column![
                heading(None, "Bookmarks"),
                Row::with_children(chips).spacing(8).wrap()
            ]
            .spacing(14),
        );
    }
    if !chapters.is_empty() {
        body = body.push(chapter_list(app, view, color));
    }
    scrollable(column![
        backdrop(app, title, header),
        container(padded(body)).center_x(Length::Fill)
    ])
    .height(Length::Fill)
    .style(theme::scroll)
    .into()
}

fn chapter_list<'a>(app: &'a App, view: &'a SeriesView, color: Color) -> Element<'a, Message> {
    let source = view.progress_source();
    let source = &source;
    let chapters = view.chapters();
    let order: Box<dyn Iterator<Item = usize>> = if app.newest_first {
        Box::new((0..chapters.len()).rev())
    } else {
        Box::new(0..chapters.len())
    };
    let hairline = || {
        container(space())
            .width(Length::Fill)
            .height(1)
            .style(theme::fill(theme::alpha(colors().text, 0.06), 0.0))
    };
    let mut list = Column::new();
    let mut shown = 0;
    for i in order {
        let ch = &chapters[i];
        let progress = view.progress.get(&ch.number);
        let read = progress.is_some_and(|p| p.read);
        if read && app.unread_only {
            continue;
        }
        if shown > 0 {
            list = list.push(hairline());
        }
        shown += 1;
        let here = view.downloaded(ch.number);
        let in_progress = match progress {
            Some(p) if !p.read && (here || p.source.as_deref() == Some(source.slug())) => {
                match (p.last_page, p.page_count) {
                    (Some(page), Some(count)) => Some((page + 1, count)),
                    _ => None,
                }
            }
            _ => None,
        };
        let date = ch
            .published
            .map(|t| t.strftime("%b %-d, %Y").to_string())
            .unwrap_or_default();
        let ink = if read { colors().faint } else { colors().text };
        let mut name = row![
            text(format!("Chapter {}", ch.number))
                .font(theme::BOLD)
                .size(15)
                .color(ink)
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        if let Some(title) = ch.title.as_deref().filter(|t| !t.trim().is_empty()) {
            name = name.push(
                text(title.trim().to_string())
                    .size(14)
                    .color(if read { colors().faint } else { colors().muted })
                    .wrapping(text::Wrapping::None),
            );
        }
        if !read && is_new(ch.published) {
            name = name.push(pill("New".into(), colors().accent, true));
        }
        if here {
            name = name.push(tip(
                icon(icon::DOWNLOADED, 14.0).color(colors().muted),
                "Downloaded",
                tooltip::Position::Top,
            ));
        }
        let mut label = row![container(name).width(Length::Fill)]
            .spacing(16)
            .align_y(Alignment::Center);
        if let Some((page, count)) = in_progress {
            label = label
                .push(container(meter(page, count, color, 4.0)).width(90))
                .push(
                    text(format!("Page {page} of {count}"))
                        .font(theme::SEMI)
                        .size(12)
                        .color(color),
                );
        }
        label = label.push(text(date).size(12).color(colors().faint).width(96));
        let page = match (read, here) {
            (true, _) => 0,
            // A downloaded chapter is the same file whichever source it came from.
            (false, true) => progress.and_then(|p| p.last_page).unwrap_or(0),
            (false, false) => resume_page(progress, source),
        };
        let open = button(label)
            .on_press(Message::Read(i, page))
            .width(Length::Fill)
            .padding([13, 12])
            .clip(true)
            .style(theme::row);
        let mark = button(
            icon(
                if read {
                    icon::CIRCLE_CHECK
                } else {
                    icon::CIRCLE
                },
                18.0,
            )
            .color(if read { color } else { colors().faint }),
        )
        .on_press(Message::ToggleRead(ch.number))
        .padding(9)
        .style(theme::round_icon(false));
        let mark = tip(
            mark,
            if read {
                "Mark as unread"
            } else {
                "Mark as read"
            },
            tooltip::Position::Left,
        );
        let fetch = download_control(app, view, ch, i, here);
        list = list.push(
            row![mark, open, fetch]
                .spacing(4)
                .align_y(Alignment::Center),
        );
    }
    if shown == 0 {
        list = list.push(
            container(
                text("You've read every chapter here.")
                    .size(14)
                    .color(colors().muted),
            )
            .padding([20, 12]),
        );
    }
    let read = view.read_count();
    let order = button(
        row![
            icon(icon::SORT, 14.0),
            text(if app.newest_first {
                "Newest first"
            } else {
                "Oldest first"
            })
            .font(theme::SEMI)
            .size(12),
        ]
        .spacing(7)
        .align_y(Alignment::Center),
    )
    .on_press(Message::SortChapters)
    .padding([8, 14])
    .style(theme::tab(false));
    column![
        row![
            column![
                heading(None, "Chapters"),
                text(format!("{read} of {} read", chapters.len()))
                    .size(13)
                    .color(colors().muted),
            ]
            .spacing(4)
            .width(Length::Fill),
            container(meter(read as u32, chapters.len() as u32, color, 5.0)).width(180),
            space().width(14),
            segmented(vec![
                seg_text("All", !app.unread_only, Message::UnreadOnly(false)),
                seg_text("Unread", app.unread_only, Message::UnreadOnly(true)),
            ]),
            order,
        ]
        .spacing(10)
        .align_y(Alignment::Center),
        list,
    ]
    .spacing(14)
    .into()
}

/// A chapter's download button: download, queued, how far, failed, or delete.
fn download_control<'a>(
    app: &'a App,
    view: &'a SeriesView,
    ch: &'a ChapterRef,
    i: usize,
    here: bool,
) -> Element<'a, Message> {
    let round = |glyph: char, ink: Color, msg: Message| {
        button(icon(glyph, 17.0).color(ink))
            .on_press(msg)
            .padding(9)
            .style(theme::round_icon(false))
    };
    let control: Element<'a, Message> = match app.downloads.state(view.series.id, ch.number) {
        _ if here => tip(
            round(
                icon::TRASH,
                colors().faint,
                Message::DeleteDownload(ch.number),
            ),
            "Delete download",
            tooltip::Position::Left,
        ),
        Some((id, DownloadState::Running(done, total))) => tip(
            button(
                text(percent(done, total))
                    .font(theme::BOLD)
                    .size(11)
                    .color(colors().accent),
            )
            .on_press(Message::Download(DownloadMsg::Cancel(id)))
            .padding([10, 4])
            .style(theme::round_icon(false)),
            "Downloading. Click to stop",
            tooltip::Position::Left,
        ),
        Some((id, DownloadState::Waiting)) => tip(
            round(
                icon::CLOCK,
                colors().muted,
                Message::Download(DownloadMsg::Cancel(id)),
            ),
            "Waiting to download. Click to cancel",
            tooltip::Position::Left,
        ),
        Some((_, DownloadState::Failed)) => tip(
            round(icon::ALERT, colors().accent, Message::DownloadChapter(i)),
            "Download failed. Click to try again",
            tooltip::Position::Left,
        ),
        None if crate::downloadable(ch) => tip(
            round(icon::DOWNLOAD, colors().muted, Message::DownloadChapter(i)),
            "Download",
            tooltip::Position::Left,
        ),
        None => space().into(),
    };
    container(control).width(40).center_x(40).into()
}

fn percent(done: usize, total: usize) -> String {
    format!("{}%", (done * 100).checked_div(total).unwrap_or(0))
}

/// New chapters of the library's series, by the day they were found.
pub fn updates(app: &App) -> Element<'_, Message> {
    let c = colors();
    let status = match app.checking {
        Some(check) => format!(
            "Looking for new chapters: {} of {} series",
            check.done, check.total
        ),
        None => match app.prefs.checked_at {
            Some(at) => format!("Last looked {}", relative(at)),
            None => "Not looked for new chapters yet".to_string(),
        },
    };
    let refresh = button(
        row![
            icon(icon::REFRESH, 14.0),
            text("Check now").font(theme::SEMI).size(13)
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .on_press_maybe(app.checking.is_none().then_some(Message::CheckUpdates))
    .padding([8, 16])
    .style(theme::secondary);
    let header = row![
        column![
            text("Updates").font(theme::BLACK).size(38),
            text(status).size(13).color(c.muted),
        ]
        .spacing(4)
        .width(Length::Fill),
        refresh,
    ]
    .align_y(Alignment::End);

    let mut list = Column::new().spacing(2);
    let mut day = None;
    for (i, (new, here)) in app.updates.iter().enumerate() {
        let this = day_of(new.found_at);
        if day.as_ref() != Some(&this) {
            list = list.push(
                container(
                    text(day_label(&this))
                        .font(theme::BOLD)
                        .size(14)
                        .color(c.muted),
                )
                .padding(Padding {
                    top: if day.is_some() { 18.0 } else { 0.0 },
                    bottom: 6.0,
                    left: 12.0,
                    right: 0.0,
                }),
            );
            day = Some(this);
        }
        let title = &new.series.title;
        let ink = if new.read { c.faint } else { c.text };
        let mut chapter = format!("Chapter {}", new.chapter);
        if let Some(name) = new
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            chapter = format!("{chapter} · {name}");
        }
        let fetch: Element<'_, Message> = match app.downloads.state(new.series.id, new.chapter) {
            _ if *here => tip(
                container(icon(icon::DOWNLOADED, 16.0).color(c.faint)).padding(10),
                "Downloaded",
                tooltip::Position::Left,
            ),
            Some((_, DownloadState::Running(done, total))) => container(
                text(percent(done, total))
                    .font(theme::BOLD)
                    .size(11)
                    .color(c.accent),
            )
            .padding([10, 4])
            .into(),
            Some((_, DownloadState::Waiting)) => tip(
                container(icon(icon::CLOCK, 16.0).color(c.muted)).padding(10),
                "Waiting to download",
                tooltip::Position::Left,
            ),
            _ => tip(
                button(icon(icon::DOWNLOAD, 17.0).color(c.muted))
                    .on_press(Message::DownloadNew(i))
                    .padding(9)
                    .style(theme::round_icon(false)),
                "Download",
                tooltip::Position::Left,
            ),
        };
        let line = row![
            cover(
                app,
                title,
                46.0.into(),
                (46.0 * COVER_RATIO).into(),
                16.0,
                5.0
            ),
            column![
                text(title).font(theme::BOLD).size(16).color(ink),
                text(chapter)
                    .size(13)
                    .color(if new.read { c.faint } else { c.muted })
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(3)
            .width(Length::Fill),
            text(time_of(new.found_at)).size(12).color(c.faint),
        ]
        .spacing(18)
        .align_y(Alignment::Center);
        let open = button(line)
            .on_press(Message::ReadChapter(new.series.id, new.chapter))
            .width(Length::Fill)
            .padding([8, 12])
            .clip(true)
            .style(theme::row);
        list = list.push(
            row![open, container(fetch).width(40).center_x(40)]
                .spacing(4)
                .align_y(Alignment::Center),
        );
    }
    let body: Element<'_, Message> = if app.updates.is_empty() {
        text("New chapters of the series in your library show up here.")
            .size(15)
            .color(c.muted)
            .into()
    } else {
        list.into()
    };
    scroll_page(column![header, body].spacing(22))
}

/// The chapter downloading, the ones waiting, and the ones that failed.
pub fn downloads(app: &App) -> Element<'_, Message> {
    let c = colors();
    let q = &app.downloads;
    let line = |job: &'_ crate::downloads::Job,
                detail: Element<'static, Message>,
                end: Vec<Element<'static, Message>>| {
        let mut r = row![
            cover(
                app,
                &job.title,
                40.0.into(),
                (40.0 * COVER_RATIO).into(),
                14.0,
                5.0
            ),
            column![text(job.title.clone()).font(theme::BOLD).size(15), detail,]
                .spacing(5)
                .width(Length::Fill),
        ]
        .spacing(16)
        .align_y(Alignment::Center)
        .padding([8, 12]);
        for e in end {
            r = r.push(e);
        }
        r
    };
    let cancel = |id: u64, label: &'static str| -> Element<'static, Message> {
        tip(
            button(icon(icon::CLOSE, 15.0))
                .on_press(Message::Download(DownloadMsg::Cancel(id)))
                .padding(9)
                .style(theme::round_icon(false)),
            label,
            tooltip::Position::Left,
        )
    };
    let mut list = Column::new().spacing(2);
    if let Some(r) = &q.running {
        let color = theme::vivid(cover_color(app, &r.job.title));
        let pages = if r.total == 0 {
            "Finding its pages".to_string()
        } else {
            format!("Page {} of {}", r.done, r.total)
        };
        let detail = column![
            row![
                text(format!("Chapter {}", r.job.chapter.number))
                    .size(13)
                    .color(c.muted),
                text(pages).size(12).color(c.faint),
            ]
            .spacing(12),
            container(meter(r.done as u32, r.total.max(1) as u32, color, 4.0)).max_width(420),
        ]
        .spacing(8)
        .into();
        list = list.push(line(&r.job, detail, vec![cancel(r.job.id, "Stop")]));
    }
    for job in &q.waiting {
        let detail = text(format!("Chapter {} · waiting", job.chapter.number))
            .size(13)
            .color(c.muted)
            .into();
        list = list.push(line(
            job,
            detail,
            vec![cancel(job.id, "Take off the queue")],
        ));
    }
    let mut failed = Column::new().spacing(2);
    for (job, error) in &q.failed {
        let detail = column![
            text(format!("Chapter {}", job.chapter.number))
                .size(13)
                .color(c.muted),
            text(error.clone()).size(12).color(c.faint),
        ]
        .spacing(3)
        .into();
        let retry: Element<'static, Message> = tip(
            button(icon(icon::REFRESH, 15.0))
                .on_press(Message::Download(DownloadMsg::Retry(job.id)))
                .padding(9)
                .style(theme::round_icon(false)),
            "Try again",
            tooltip::Position::Left,
        );
        failed = failed.push(line(job, detail, vec![retry, cancel(job.id, "Forget it")]));
    }
    let mut body = column![text("Downloads").font(theme::BLACK).size(38)].spacing(22);
    if q.pending() > 0 {
        body = body.push(list);
    } else {
        body = body.push(
            text("Nothing is downloading. Downloaded chapters are under Library, Downloaded.")
                .size(15)
                .color(c.muted),
        );
    }
    if !q.failed.is_empty() {
        let clear = button(text("Clear").font(theme::SEMI).size(13))
            .on_press(Message::Download(DownloadMsg::ClearFailed))
            .padding([7, 16])
            .style(theme::secondary);
        body = body.push(
            column![
                row![
                    heading(Some(icon::ALERT), "Failed").width(Length::Fill),
                    clear
                ]
                .align_y(Alignment::Center),
                failed
            ]
            .spacing(12),
        );
    }
    scroll_page(body)
}

/// A part of the settings screen, picked in its list on the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pane {
    #[default]
    Reading,
    Appearance,
    Library,
    Tracking,
    Window,
    Terminal,
    Keyboard,
    About,
}

impl Pane {
    pub const ALL: [Pane; 8] = [
        Pane::Reading,
        Pane::Appearance,
        Pane::Library,
        Pane::Tracking,
        Pane::Window,
        Pane::Terminal,
        Pane::Keyboard,
        Pane::About,
    ];

    fn name(self) -> &'static str {
        match self {
            Pane::Reading => "Reading",
            Pane::Appearance => "Appearance",
            Pane::Library => "Library",
            Pane::Tracking => "Tracking",
            Pane::Window => "Window",
            Pane::Terminal => "Terminal app",
            Pane::Keyboard => "Keyboard",
            Pane::About => "About",
        }
    }

    fn glyph(self) -> char {
        match self {
            Pane::Reading => icon::BOOK,
            Pane::Appearance => icon::PALETTE,
            Pane::Library => icon::LIBRARY,
            Pane::Tracking => icon::LINK,
            Pane::Window => icon::APP_WINDOW,
            Pane::Terminal => icon::TERMINAL,
            Pane::Keyboard => icon::KEYBOARD,
            Pane::About => icon::INFO,
        }
    }

    fn summary(self) -> &'static str {
        match self {
            Pane::Reading => "How chapters show when you open them.",
            Pane::Appearance => "hon's colours, or your desktop's theme.",
            Pane::Library => "Where comics are read from, and where downloads go.",
            Pane::Tracking => {
                "Reading progress kept on a tracker, where apps like Mihon see it too."
            }
            Pane::Window => "Tabs, and what happens when hon is opened again.",
            Pane::Terminal => "Saved to config.toml, which hon in the terminal reads.",
            Pane::Keyboard => "Keys that work while reading and around the app.",
            Pane::About => "Your sources, tracking and data.",
        }
    }
}

pub fn settings<'a>(app: &'a App, ctx: &'a Ctx) -> Element<'a, Message> {
    let current = app.settings_pane();
    let mut nav = Column::new().spacing(2).width(176);
    for pane in Pane::ALL {
        let on = pane == current;
        nav = nav.push(
            button(
                row![
                    icon(pane.glyph(), 16.0).color(if on {
                        colors().accent
                    } else {
                        colors().muted
                    }),
                    text(pane.name()).font(theme::SEMI).size(14),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SettingsPane(pane))
            .padding([9, 12])
            .width(Length::Fill)
            .style(theme::nav(on)),
        );
    }
    let body = match current {
        Pane::Reading => reading_settings(app),
        Pane::Appearance => appearance_settings(app),
        Pane::Library => library_settings(app),
        Pane::Tracking => tracking_settings(app, ctx),
        Pane::Window => window_settings(app),
        Pane::Terminal => terminal_settings(app),
        Pane::Keyboard => vec![group(None, keyboard_rows())],
        Pane::About => about_settings(app, ctx),
    };
    let body = column![
        column![
            text(current.name()).font(theme::HEAVY).size(26),
            text(current.summary()).size(14).color(colors().muted),
        ]
        .spacing(6),
        Column::with_children(body).spacing(28),
    ]
    .spacing(28)
    .max_width(720);
    // Only the pane scrolls: the list of panes stays where it is.
    let body = scrollable(container(body).padding(Padding {
        bottom: 72.0,
        right: 16.0,
        ..Padding::ZERO
    }))
    .height(Length::Fill)
    .width(Length::Fill)
    .style(theme::scroll);
    let page = container(
        column![
            text("Settings").font(theme::BLACK).size(38),
            row![nav, body].spacing(36).height(Length::Fill),
        ]
        .spacing(28)
        .height(Length::Fill),
    )
    .max_width(CONTENT_MAX)
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(Padding {
        top: 12.0,
        right: 20.0,
        bottom: 0.0,
        left: 36.0,
    });
    container(page)
        .center_x(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// A setting: its name, and a line of help when there's one, with `control` at the end.
pub(crate) fn setting<'a>(
    name: &'a str,
    help: impl text::IntoFragment<'a>,
    control: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let help = help.into_fragment();
    let mut label = column![text(name).font(theme::SEMI).size(15)].spacing(3);
    if !help.is_empty() {
        label = label.push(
            text(help)
                .size(13)
                .color(colors().muted)
                .wrapping(text::Wrapping::WordOrGlyph),
        );
    }
    row![label.width(Length::Fill), control.into()]
        .spacing(24)
        .align_y(Alignment::Center)
        .padding([15, 0])
        .into()
}

/// Rows in a card, a hairline between each, under an optional heading.
fn group<'a>(title: Option<&'a str>, rows: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    let mut card = Column::new();
    for (i, row) in rows.into_iter().enumerate() {
        if i > 0 {
            card = card.push(
                container(space())
                    .width(Length::Fill)
                    .height(1)
                    .style(theme::fill(theme::alpha(colors().text, 0.07), 0.0)),
            );
        }
        card = card.push(row);
    }
    let card = container(card)
        .padding([2, 20])
        .width(Length::Fill)
        .style(theme::fill(theme::colors().surface, 12.0));
    match title {
        Some(title) => column![
            container(text(title).font(theme::BOLD).size(14).color(colors().muted)).padding([0, 4]),
            card
        ]
        .spacing(10)
        .into(),
        None => card.into(),
    }
}

pub(crate) fn switch<'a>(on: bool, change: impl Fn(bool) -> Message + 'a) -> Element<'a, Message> {
    toggler(on)
        .on_toggle(change)
        .size(22)
        .style(theme::switch)
        .into()
}

fn reading_settings(app: &App) -> Vec<Element<'_, Message>> {
    let r = &app.prefs.reader;
    let choice =
        |label: &'static str, on: bool, change: Pref| seg_text(label, on, Message::Pref(change));
    let pages = r.mode == Mode::Pages;
    let in_pages = if pages {
        ""
    } else {
        "Used when showing pages."
    };
    vec![
        group(
            Some("Layout"),
            vec![
                setting(
                    "Show chapters as",
                    "For a series read for the first time. Each series keeps the one it was \
                     last read as.",
                    segmented(vec![
                        choice("Strip", !pages, Pref::Mode(Mode::Strip)),
                        choice("Pages", pages, Pref::Mode(Mode::Pages)),
                    ]),
                ),
                setting(
                    "Page order",
                    "Manga reads right to left.",
                    segmented(vec![
                        choice("Right to left", r.right_to_left, Pref::RightToLeft(true)),
                        choice("Left to right", !r.right_to_left, Pref::RightToLeft(false)),
                    ]),
                ),
                setting(
                    "Two pages side by side",
                    if pages {
                        "Like an open book. The first page stays alone."
                    } else {
                        "Used when showing pages. The first page stays alone."
                    },
                    switch(r.two_pages, |on| Message::Pref(Pref::TwoPages(on))),
                ),
                setting(
                    "Page size",
                    in_pages,
                    segmented(vec![
                        choice("Fit", r.fit == Fit::Page, Pref::Fit(Fit::Page)),
                        choice("Width", r.fit == Fit::Width, Pref::Fit(Fit::Width)),
                        choice("Height", r.fit == Fit::Height, Pref::Fit(Fit::Height)),
                        choice("Original", r.fit == Fit::Original, Pref::Fit(Fit::Original)),
                    ]),
                ),
                setting(
                    "Go on to the next chapter",
                    "In the strip, the next chapter starts under the one you finish, and \
                     scrolling up goes back into the one before. In pages, turning past the \
                     last page opens the next chapter.",
                    switch(r.continuous, |on| Message::Pref(Pref::Continuous(on))),
                ),
            ],
        ),
        group(
            Some("Look"),
            vec![setting(
                "Behind the pages",
                "Look is the background of the look you picked. Black hides the window's \
                 edges; white suits pages with white margins.",
                segmented(vec![
                    choice("Look", r.backdrop == Backdrop::Ink, Pref::Backdrop(Backdrop::Ink)),
                    choice(
                        "Black",
                        r.backdrop == Backdrop::Black,
                        Pref::Backdrop(Backdrop::Black),
                    ),
                    choice("Grey", r.backdrop == Backdrop::Gray, Pref::Backdrop(Backdrop::Gray)),
                    choice(
                        "White",
                        r.backdrop == Backdrop::Paper,
                        Pref::Backdrop(Backdrop::Paper),
                    ),
                ]),
            )],
        ),
        row![
            icon(icon::SLIDERS, 14.0).color(colors().faint),
            text("Brightness, colour, click zones and the rest are in the reader: press o while reading.")
                .size(13)
                .color(colors().faint),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .padding([0, 4])
        .into(),
    ]
}

fn appearance_settings(app: &App) -> Vec<Element<'_, Message>> {
    let c = colors();
    let mut out = vec![
        look_cards(app, true),
        crate::welcome::preview(),
        look_switches(app),
    ];
    if let Err(e) = &app.theme_status {
        out.push(
            row![
                icon(icon::ALERT, 14.0).color(c.danger),
                text(format!("Showing hon's own colours: {e}"))
                    .size(13)
                    .color(c.muted)
                    .wrapping(text::Wrapping::WordOrGlyph),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .padding([0, 4])
            .into(),
        );
    }
    if let Some(places) = &app.places {
        out.push(
            row![
                icon(icon::INFO, 14.0).color(c.faint),
                text(format!(
                    "Your own colours go in {}. matugen, wallust, tinty and Stylix can write it \
                     from the templates in hon's contrib/themes.",
                    hon::config::collapse_home(&places.hon_config.join("theme.toml"))
                ))
                .size(13)
                .color(c.faint)
                .wrapping(text::Wrapping::WordOrGlyph),
            ]
            .spacing(10)
            .padding([0, 4])
            .into(),
        );
    }
    out
}

/// A look's colors in small: its sidebar, two lines of text, the accent and a card.
fn swatch<'a>(p: Palette) -> Element<'a, Message> {
    let block = |c: Color, w: Length, h: Length, r: f32| {
        container(space())
            .width(w)
            .height(h)
            .style(theme::fill(c, r))
    };
    container(row![
        block(p.deep, Length::Fixed(20.0), Length::Fill, 0.0),
        column![
            block(p.text, Length::Fixed(52.0), Length::Fixed(6.0), 3.0),
            block(p.muted, Length::Fixed(74.0), Length::Fixed(5.0), 2.5),
            space().height(Length::Fill),
            row![
                block(p.accent, Length::Fixed(34.0), Length::Fixed(13.0), 6.5),
                block(p.surface, Length::Fixed(24.0), Length::Fixed(13.0), 6.5),
            ]
            .spacing(5),
        ]
        .spacing(6)
        .padding(10),
    ])
    .height(74)
    .width(Length::Fill)
    .clip(true)
    .style(move |_: &iced::Theme| container::Style {
        background: Some(p.bg.into()),
        border: iced::Border {
            color: p.line,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

/// The looks to pick from, three to a row. `marked` outlines the one in use; the welcome
/// leaves it off until one's been picked.
pub(crate) fn look_cards(app: &App, marked: bool) -> Element<'_, Message> {
    let c = colors();
    let mut cards: Vec<Element<'_, Message>> = Vec::new();
    for choice in &app.themes {
        let (swatch, label, label_color) = match &choice.read {
            Ok(loaded) => (
                swatch(loaded.palette),
                choice
                    .source
                    .blurb()
                    .map_or_else(|| loaded.label.clone(), str::to_string),
                c.faint,
            ),
            Err(e) => (swatch(Palette::DARK), e.clone(), c.danger),
        };
        let on = marked && app.prefs.theme == choice.source;
        cards.push(
            button(
                column![
                    swatch,
                    text(choice.source.name()).font(theme::BOLD).size(14),
                    text(label)
                        .size(12)
                        .color(label_color)
                        .wrapping(text::Wrapping::WordOrGlyph),
                ]
                .spacing(6),
            )
            .on_press_maybe(
                choice
                    .read
                    .is_ok()
                    .then(|| Message::Theme(choice.source.clone())),
            )
            .padding(10)
            .width(Length::Fill)
            .style(theme::choice(on))
            .into(),
        );
    }
    cards.push(
        button(
            column![
                container(icon(icon::FOLDER, 20.0).color(c.muted))
                    .center_x(Length::Fill)
                    .center_y(74),
                text("base16 scheme").font(theme::BOLD).size(14),
                text("Pick a .yaml file").size(12).color(c.faint),
            ]
            .spacing(6),
        )
        .on_press(Message::PickScheme)
        .padding(10)
        .width(Length::Fill)
        .style(theme::choice(false))
        .into(),
    );
    let mut grid = Column::new().spacing(12);
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let mut line = Row::new().spacing(12);
        for _ in 0..3 {
            line = line.push(match cards.next() {
                Some(card) => card,
                None => space().width(Length::Fill).into(),
            });
        }
        grid = grid.push(line);
    }
    grid.into()
}

/// Series colours, and glass on macOS.
pub(crate) fn look_switches(app: &App) -> Element<'_, Message> {
    let mut rows = vec![setting(
        "Series colours from covers",
        "Each series brings its cover's colour to its page and the reader.",
        switch(app.prefs.cover_colors, |on| {
            Message::Pref(Pref::CoverColors(on))
        }),
    )];
    if cfg!(target_os = "macos") {
        rows.push(setting(
            "Glass window",
            "The desktop shows through the whole window, blurred.",
            switch(app.prefs.glass, |on| Message::Pref(Pref::Glass(on))),
        ));
    }
    group(None, rows)
}

/// Where comics are read from and downloads go: `library` and the download keys of
/// `config.toml`, which the terminal app reads too; and AniList artwork.
fn library_settings(app: &App) -> Vec<Element<'_, Message>> {
    let mut out = Vec::new();
    if let Some(config) = app.config() {
        let mut folders: Vec<Element<'_, Message>> = Vec::new();
        for (i, dir) in config.library.iter().enumerate() {
            let remove = button(icon(icon::CLOSE, 14.0))
                .on_press(Message::RemoveFolder(i))
                .padding(7)
                .style(theme::round_icon(false));
            folders.push(folder_row(
                dir,
                tip(remove, "Stop reading this folder", tooltip::Position::Left),
            ));
        }
        if folders.is_empty() {
            folders.push(
                container(
                    text("No folders yet. Each folder in one becomes a series, its comic files and image folders the chapters.")
                        .size(13)
                        .color(colors().muted),
                )
                .padding([16, 0])
                .into(),
            );
        }
        folders.push(
            container(
                button(
                    row![
                        icon(icon::FOLDER_PLUS, 15.0).color(colors().accent),
                        text("Add folder")
                            .font(theme::SEMI)
                            .size(14)
                            .color(colors().text)
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::PickFolder(Folder::Library))
                .padding([8, 10])
                .style(theme::ghost),
            )
            .padding([8, 0])
            .into(),
        );
        out.push(group(Some("Library folders"), folders));

        let format = config.format;
        let choose = |label: &'static str, f: Format| {
            seg_text(label, format == f, Message::Config(Setting::Format(f)))
        };
        let change = button(text("Change").font(theme::SEMI).size(13))
            .on_press(Message::PickFolder(Folder::Downloads))
            .padding([7, 16])
            .style(theme::secondary);
        out.push(group(
            Some("Downloads"),
            vec![
                setting(
                    "Save to",
                    hon::config::collapse_home(&config.download_dir),
                    change,
                ),
                setting(
                    "Format",
                    "PDF and CBZ open in most comic readers.",
                    segmented(vec![
                        choose("PDF", Format::Pdf),
                        choose("CBZ", Format::Cbz),
                        choose("Images", Format::Images),
                    ]),
                ),
            ],
        ));
    }
    out.push(group(
        Some("Updates"),
        vec![setting(
            "Look for new chapters when hon starts",
            "At most once an hour. Updates can look any time.",
            switch(app.prefs.check_on_start, |on| {
                Message::Pref(Pref::CheckOnStart(on))
            }),
        )],
    ));
    out.push(group(
        Some("Artwork"),
        vec![setting(
            "Look up artwork on AniList",
            "Covers, banners, descriptions and trending, kept on disk.",
            switch(app.prefs.covers, |on| Message::Pref(Pref::Covers(on))),
        )],
    ));
    out
}

/// A library folder: its icon and path, with `end` at the row's end.
fn folder_row<'a>(dir: &std::path::Path, end: Element<'a, Message>) -> Element<'a, Message> {
    row![
        icon(icon::FOLDER, 15.0).color(colors().muted),
        text(hon::config::collapse_home(dir))
            .size(14)
            .width(Length::Fill)
            .wrapping(text::Wrapping::WordOrGlyph),
        end,
    ]
    .spacing(14)
    .align_y(Alignment::Center)
    .padding([10, 0])
    .into()
}

fn window_settings(app: &App) -> Vec<Element<'_, Message>> {
    vec![group(
        None,
        vec![
            setting(
                "Read in tabs",
                "Each series you read gets a tab, and the tabs open again next time.",
                switch(app.prefs.tabs, |on| Message::Pref(Pref::Tabs(on))),
            ),
            setting(
                "Use one window",
                "Opening hon or a comic again goes to the open window. Applies after a restart.",
                switch(app.prefs.one_window, |on| {
                    Message::Pref(Pref::OneWindow(on))
                }),
            ),
        ],
    )]
}

/// Logging in to AniList and out, and which entry each library series is: what `hon login`,
/// `hon logout` and `hon track` do.
fn tracking_settings<'a>(app: &'a App, ctx: &'a Ctx) -> Vec<Element<'a, Message>> {
    let page = app.tracking();
    let mut out = Vec::new();
    if let Some(status) = tracking_status(page) {
        out.push(status);
    }
    let Some(t) = &ctx.tracking else {
        out.push(group(Some("AniList"), login_rows(page)));
        return out;
    };
    let log_out = button(
        row![
            icon(icon::LOG_OUT, 14.0),
            text("Log out").font(theme::SEMI).size(13)
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .on_press(Message::Tracking(TrackingMsg::LogOut))
    .padding([7, 16])
    .style(theme::secondary);
    let sync = button(
        row![
            icon(icon::REFRESH, 14.0),
            text(if page.syncing {
                "Syncing…"
            } else {
                "Sync now"
            })
            .font(theme::SEMI)
            .size(13)
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .on_press_maybe((!page.syncing).then_some(Message::Tracking(TrackingMsg::Sync)))
    .padding([7, 16])
    .style(theme::secondary);
    out.push(group(
        Some("AniList"),
        vec![
            setting(
                "Logged in",
                format!(
                    "As {}. Chapters you finish raise your progress there, and hon never \
                     lowers it. Each series' entry is on its page, under AniList.",
                    t.login.name
                ),
                log_out,
            ),
            setting(
                "Library and list",
                "Manga on your AniList list join the library, and library series with an \
                 entry go on your list. hon does this when it starts. A series you take out \
                 of the library stays out.",
                sync,
            ),
        ],
    ));
    out
}

/// What came of the last thing done on the Tracking pane.
fn tracking_status(page: &crate::tracking::Page) -> Option<Element<'_, Message>> {
    let (glyph, color, message) = match (&page.error, &page.notice) {
        (Some(e), _) => (icon::ALERT, colors().danger, e.as_str()),
        (None, Some(n)) => (icon::CIRCLE_CHECK, colors().accent, n.as_str()),
        (None, None) => return None,
    };
    Some(
        container(
            row![
                icon(glyph, 16.0).color(color),
                text(message).size(13).width(Length::Fill)
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([12, 16])
        .width(Length::Fill)
        .style(theme::fill(theme::alpha(color, 0.1), 10.0))
        .into(),
    )
}

/// Logging in: a button, then where to paste the token AniList shows.
fn login_rows(page: &crate::tracking::Page) -> Vec<Element<'_, Message>> {
    if !page.pasting {
        let log_in = button(
            row![
                icon(icon::LOG_IN, 14.0),
                text("Log in").font(theme::BOLD).size(13)
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .on_press(Message::Tracking(TrackingMsg::LogIn))
        .padding([7, 16])
        .style(theme::primary);
        return vec![setting(
            "Not logged in",
            "Log in and the chapters you read go to your AniList list, where Mihon and \
             other apps see them.",
            log_in,
        )];
    }
    let open_again = button(
        row![
            icon(icon::EXTERNAL, 14.0),
            text("Open again").font(theme::SEMI).size(13)
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .on_press(Message::Tracking(TrackingMsg::OpenPage))
    .padding([7, 16])
    .style(theme::secondary);
    let input = text_input("Token", &page.token)
        .id(crate::tracking::TOKEN_INPUT)
        .secure(true)
        .on_input(|t| Message::Tracking(TrackingMsg::Token(t)))
        .on_submit(Message::Tracking(TrackingMsg::Check))
        .padding([8, 12])
        .size(13)
        .width(Length::Fill)
        .style(theme::search);
    let ready = !page.checking && !page.token.trim().is_empty();
    let save = button(
        text(if page.checking {
            "Checking…"
        } else {
            "Log in"
        })
        .font(theme::BOLD)
        .size(13),
    )
    .on_press_maybe(ready.then_some(Message::Tracking(TrackingMsg::Check)))
    .padding([8, 16])
    .style(theme::primary);
    let cancel = button(text("Cancel").font(theme::SEMI).size(13))
        .on_press(Message::Tracking(TrackingMsg::CancelLogIn))
        .padding([8, 12])
        .style(theme::ghost);
    vec![
        setting(
            "Approve hon on AniList",
            "AniList opened in your browser. Approve hon there, then paste the token it \
             shows here.",
            open_again,
        ),
        row![input, save, cancel]
            .spacing(8)
            .align_y(Alignment::Center)
            .padding([15, 0])
            .into(),
    ]
}

/// The series' AniList entry on its page, while logged in: opens the picker.
fn anilist_button<'a>(app: &'a App, view: &'a SeriesView) -> Option<Element<'a, Message>> {
    if !app.logged_in() {
        return None;
    }
    let on = view.link.as_ref().is_some_and(|l| l.remote_id.is_some());
    let label = row![
        icon(if on { icon::CIRCLE_CHECK } else { icon::LINK }, 16.0),
        text("AniList").font(theme::BOLD).size(15)
    ]
    .spacing(9)
    .align_y(Alignment::Center);
    let open = match &view.linking {
        Some(_) => Message::LinkLater(view.series.id),
        None => Message::ChangeLink(view.series.id),
    };
    let button = button(label)
        .on_press_maybe(view.group.is_some().then_some(open))
        .padding([12, 22])
        .style(theme::secondary);
    let tip_text = match (on, &view.link) {
        (true, _) => "Tracked on AniList",
        (false, Some(_)) => "Not tracked",
        (false, None) => "Pick its AniList entry",
    };
    Some(tip(button, tip_text, tooltip::Position::Top))
}

/// Asks which AniList entry the series is, over the reader or its page: AniList's matches
/// as posters in a row, picked with a click or ← → and Enter.
pub fn link_popup<'a>(
    screen: Element<'a, Message>,
    p: &'a crate::tracking::Picking,
    view: &'a SeriesView,
) -> Element<'a, Message> {
    let series = p.series;
    let current = view.link.as_ref().and_then(|l| l.remote_id);
    let close = button(icon(icon::CLOSE, 16.0))
        .on_press(Message::LinkLater(series))
        .padding(8)
        .style(theme::round_icon(false));
    let head = row![
        column![
            text("Which AniList entry is this?")
                .font(theme::HEAVY)
                .size(26),
            text(format!(
                "Your progress in {} goes to the one you pick.",
                view.series.title
            ))
            .size(14)
            .color(colors().muted),
        ]
        .spacing(6)
        .width(Length::Fill),
        close,
    ]
    .align_y(Alignment::Start);
    let found: Element<'a, Message> = match &p.matches {
        None => text("Searching AniList…")
            .size(14)
            .color(colors().muted)
            .into(),
        Some(Err(e)) => text(e.as_str()).size(14).color(colors().danger).into(),
        Some(Ok(matches)) if matches.is_empty() => {
            text(format!("AniList has nothing called \"{}\".", p.title))
                .size(14)
                .color(colors().muted)
                .into()
        }
        Some(Ok(matches)) => {
            let posters = matches.iter().enumerate().map(|(i, m)| {
                poster_card(
                    m,
                    p.posters.get(&m.id),
                    i == p.selected,
                    current == Some(m.id),
                    series,
                )
            });
            scrollable(Row::with_children(posters).spacing(14).padding(Padding {
                bottom: 14.0,
                ..Padding::ZERO
            }))
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(4).scroller_width(4),
            ))
            .style(theme::scroll)
            .into()
        }
    };
    let untracked = view.link.as_ref().is_some_and(|l| l.remote_id.is_none());
    let dont = button(
        text(if untracked {
            "Not tracked"
        } else {
            "Don't track it"
        })
        .font(theme::SEMI)
        .size(13),
    )
    .on_press(Message::Link(series, Choice::DontTrack))
    .padding([8, 14])
    .style(theme::ghost);
    let later = button(
        text(if view.link.is_some() {
            "Cancel"
        } else {
            "Not now"
        })
        .font(theme::SEMI)
        .size(13),
    )
    .on_press(Message::LinkLater(series))
    .padding([8, 18])
    .style(theme::secondary);
    let keys = text("← → to choose, Enter to pick")
        .size(12)
        .color(colors().faint);
    let foot = row![dont, keys, space().width(Length::Fill), later]
        .spacing(16)
        .align_y(Alignment::Center);
    let card = container(column![head, found, foot].spacing(24))
        .padding(30)
        .max_width(980)
        .style(theme::floating);
    let scrim = container(opaque(card))
        .center(Length::Fill)
        .padding(32)
        .style(theme::fill(theme::alpha(colors().deep, 0.78), 0.0));
    stack![screen, opaque(scrim)].into()
}

const POSTER_WIDTH: f32 = 150.0;

/// One AniList match: its poster, title and kind, outlined while it's the one ← → are on.
fn poster_card<'a>(
    m: &'a hon_core::track::Match,
    poster: Option<&'a image::Handle>,
    selected: bool,
    current: bool,
    series: i64,
) -> Element<'a, Message> {
    let height = POSTER_WIDTH * COVER_RATIO;
    let art: Element<'a, Message> = match poster {
        Some(handle) => image(handle.clone())
            .width(POSTER_WIDTH)
            .height(height)
            .content_fit(ContentFit::Cover)
            .border_radius(8.0)
            .into(),
        None => container(space())
            .width(POSTER_WIDTH)
            .height(height)
            .style(theme::fill(theme::alpha(colors().text, 0.06), 8.0))
            .into(),
    };
    let art: Element<'a, Message> = if current {
        stack![
            art,
            container(
                container(icon(icon::CIRCLE_CHECK, 16.0).color(colors().on_accent))
                    .padding(5)
                    .style(theme::fill(colors().accent, 100.0))
            )
            .padding(8)
            .align_right(Length::Fill)
        ]
        .into()
    } else {
        art
    };
    let mut kind = Vec::new();
    if let Some(format) = &m.format {
        kind.push(format.to_lowercase().replace('_', "-"));
    }
    if let Some(year) = m.year {
        kind.push(year.to_string());
    }
    if let Some(chapters) = m.chapters {
        kind.push(format!("{chapters} ch"));
    }
    let label = column![
        text(m.title.as_str())
            .font(theme::BOLD)
            .size(14)
            .wrapping(text::Wrapping::WordOrGlyph),
        text(kind.join(" · ")).size(12).color(colors().muted),
    ]
    .spacing(4)
    .width(POSTER_WIDTH);
    button(column![art, label].spacing(10))
        .on_press(Message::Link(series, Choice::Link(m.clone())))
        .padding(8)
        .style(theme::choice(selected))
        .into()
}

/// The keys of `config.toml` only the terminal app uses.
fn terminal_settings(app: &App) -> Vec<Element<'_, Message>> {
    let Some(config) = app.config() else {
        return Vec::new();
    };
    let reader = config.reader;
    let draft = app.viewer_draft();
    let saved = config.viewer.as_deref().unwrap_or_default();
    let viewer = draft.trim().to_string();
    let save = Message::Config(Setting::Viewer((!viewer.is_empty()).then_some(viewer)));
    let input = text_input("System default", draft)
        .on_input(Message::ViewerDraft)
        .on_submit(save.clone())
        .padding([8, 12])
        .size(13)
        .width(260)
        .style(theme::search);
    let mut viewer_row = row![input].spacing(8).align_y(Alignment::Center);
    if draft.trim() != saved {
        viewer_row = viewer_row.push(
            button(text("Save").font(theme::BOLD).size(13))
                .on_press(save)
                .padding([7, 14])
                .style(theme::primary),
        );
    }
    vec![group(
        None,
        vec![
            setting(
                "Open chapters in",
                "Where Enter on a chapter, and hon read, open it.",
                segmented(vec![
                    seg_text(
                        "hon's reader",
                        reader == Reader::Terminal,
                        Message::Config(Setting::Reader(Reader::Terminal)),
                    ),
                    seg_text(
                        "Viewer",
                        reader == Reader::Viewer,
                        Message::Config(Setting::Reader(Reader::Viewer)),
                    ),
                ]),
            ),
            setting(
                "Viewer",
                "A command, like hon-gui or open -a YACReader.",
                viewer_row,
            ),
            setting(
                "Search suggestions",
                "Titles from AniList and MangaDex as you type.",
                switch(config.suggestions, |on| {
                    Message::Config(Setting::Suggestions(on))
                }),
            ),
        ],
    )]
}

/// The shortcuts, what each does on the left and its keys as keycaps on the right.
fn keyboard_rows<'a>() -> Vec<Element<'a, Message>> {
    SHORTCUTS
        .iter()
        .map(|(keys, what)| {
            let mut caps = Row::new().spacing(6).align_y(Alignment::Center);
            for (i, key) in keys.split(", ").enumerate() {
                if i > 0 {
                    caps = caps.push(text("or").size(12).color(colors().faint));
                }
                caps = caps.push(
                    container(text(key).font(theme::BOLD).size(12))
                        .padding([3, 8])
                        .style(theme::keycap),
                );
            }
            row![text(*what).size(14).width(Length::Fill), caps]
                .spacing(16)
                .align_y(Alignment::Center)
                .padding([10, 0])
                .into()
        })
        .collect()
}

fn about_settings<'a>(app: &'a App, ctx: &'a Ctx) -> Vec<Element<'a, Message>> {
    let mut names: Vec<String> = app
        .plugin_sources()
        .iter()
        .map(|s| s.id().name().to_string())
        .collect();
    names.sort();
    let installed = match names.len() {
        0 => "None installed yet.".to_string(),
        _ => names.join(", "),
    };
    let manage = button(text("Manage").font(theme::SEMI).size(13))
        .on_press(Message::Nav(Screen::Sources))
        .padding([7, 16])
        .style(theme::secondary);
    let tracking = match &ctx.tracking {
        Some(t) => format!("Logged in to AniList as {}.", t.login.name),
        None => "Not logged in to AniList.".to_string(),
    };
    let account = button(text("Manage").font(theme::SEMI).size(13))
        .on_press(Message::SettingsPane(Pane::Tracking))
        .padding([7, 16])
        .style(theme::secondary);
    let data = app
        .data_dir()
        .map(hon::config::collapse_home)
        .unwrap_or_default();
    vec![
        group(
            None,
            vec![
                setting("Sources", installed, manage),
                setting("Tracking", tracking, account),
                setting("Your data", data, space()),
                setting(
                    "Setup",
                    "Go through the welcome again: look, reading, folders and sources.",
                    button(text("Run setup").font(theme::SEMI).size(13))
                        .on_press(Message::RunWelcome)
                        .padding([8, 16])
                        .style(theme::secondary),
                ),
            ],
        ),
        row![
            text("hon").font(theme::BLACK).size(18),
            text(format!("version {}", env!("CARGO_PKG_VERSION")))
                .size(13)
                .color(colors().faint),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .padding([0, 4])
        .into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times_read_naturally() {
        let now = 1_800_000_000;
        assert_eq!(relative_to(now - 60, now), "today");
        assert_eq!(relative_to(now - 86_400 - 5, now), "yesterday");
        assert_eq!(relative_to(now - 3 * 86_400, now), "3 days ago");
        assert_eq!(relative_to(now - 20 * 86_400, now), "2 weeks ago");
        assert!(relative_to(now - 90 * 86_400, now).starts_with("on "));
        assert_eq!(relative_to(now + 500, now), "today");
    }

    #[test]
    fn chapters_out_in_the_last_three_weeks_are_new() {
        let now = jiff::Timestamp::now().as_second();
        let at = |days: i64| jiff::Timestamp::from_second(now - days * 86_400).ok();
        assert!(is_new(at(3)));
        assert!(!is_new(at(30)));
        assert!(!is_new(None));
    }

    #[test]
    fn long_descriptions_are_cut_at_a_word() {
        assert_eq!(synopsis("Short."), ("Short.".to_string(), false));
        let long = "word ".repeat(200);
        let (short, cut) = synopsis(&long);
        assert!(cut);
        assert!(short.ends_with("word…"), "{short}");
        assert!(short.chars().count() <= SYNOPSIS + 1);
    }
}
