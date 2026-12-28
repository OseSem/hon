//! Settings: a list of panes on the left, the pane picked on the right. Only the pane
//! scrolls; the list stays where it is.

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, IntoElement, ParentElement, SharedString, Styled, div, px};
use hon::commands::Ctx;
use hon::config::{Reader, Setting};
use hon_core::download::Format;

use super::CONTENT_MAX;
use super::common::{column, group, row, seg_text, segmented, setting, switch, tip};
use super::shell::{APP_KEYS, MANGA_KEYS, NOVEL_KEYS};
use crate::new_version::{self, Msg as VersionMsg, State};
use crate::settings::{Backdrop, Fit, Mode};
use crate::theme::source::Theme as _;
use crate::theme::{self, Color, Palette, alpha, colors, icon};
use crate::tracking::Msg as TrackingMsg;
use crate::ui;
use crate::{App, Folder, Message, Pref, Screen, send, send_with};

/// A part of the settings screen, picked in its list on the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pane {
    #[default]
    Reading,
    Appearance,
    Library,
    Tracking,
    Backup,
    Window,
    Terminal,
    Keyboard,
    About,
}

impl Pane {
    pub const ALL: [Pane; 9] = [
        Pane::Reading,
        Pane::Appearance,
        Pane::Library,
        Pane::Tracking,
        Pane::Backup,
        Pane::Window,
        Pane::Terminal,
        Pane::Keyboard,
        Pane::About,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Pane::Reading => "Reading",
            Pane::Appearance => "Appearance",
            Pane::Library => "Library",
            Pane::Tracking => "Tracking",
            Pane::Backup => "Backup",
            Pane::Window => "Window",
            Pane::Terminal => "Terminal app",
            Pane::Keyboard => "Keyboard",
            Pane::About => "About",
        }
    }

    pub fn glyph(self) -> char {
        match self {
            Pane::Reading => icon::BOOK,
            Pane::Appearance => icon::PALETTE,
            Pane::Library => icon::LIBRARY,
            Pane::Tracking => icon::LINK,
            Pane::Backup => icon::ARCHIVE,
            Pane::Window => icon::APP_WINDOW,
            Pane::Terminal => icon::TERMINAL,
            Pane::Keyboard => icon::KEYBOARD,
            Pane::About => icon::INFO,
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Pane::Reading => "How chapters show when you open them.",
            Pane::Appearance => "hon's colours, or your desktop's theme.",
            Pane::Library => "Where comics are read from, and where downloads go.",
            Pane::Tracking => {
                "Reading progress kept on a tracker, where apps like Mihon see it too."
            }
            Pane::Backup => "Your library in one file, for safekeeping or another computer.",
            Pane::Window => "Tabs, and what happens when hon is opened again.",
            Pane::Terminal => "Saved to config.toml, which hon in the terminal reads.",
            Pane::Keyboard => "Keys that work while reading and around the app.",
            Pane::About => "Your sources, tracking and data.",
        }
    }
}

pub fn settings(app: &App, ctx: &Ctx) -> AnyElement {
    let c = colors();
    let current = app.settings_pane();
    let mut nav = column(2.).w(px(176.)).flex_none();
    for (i, pane) in Pane::ALL.into_iter().enumerate() {
        let on = pane == current;
        nav = nav.child(
            ui::button(
                ("pane", i),
                theme::nav(on),
                Some(send(Message::SettingsPane(pane))),
            )
            .w_full()
            .px(px(12.))
            .py(px(9.))
            .gap(px(12.))
            .child(ui::icon(pane.glyph(), 16.).text_color(if on { c.accent } else { c.muted }))
            .child(ui::text(pane.name(), 14., theme::SEMI)),
        );
    }
    let body = match current {
        Pane::Reading => reading_settings(app),
        Pane::Appearance => appearance_settings(app),
        Pane::Library => library_settings(app),
        Pane::Tracking => tracking_settings(app, ctx),
        Pane::Backup => crate::backup::pane(app),
        Pane::Window => window_settings(app),
        Pane::Terminal => terminal_settings(app),
        Pane::Keyboard => [
            ("Reading manga", MANGA_KEYS),
            ("Reading novels", NOVEL_KEYS),
            ("Everywhere", APP_KEYS),
        ]
        .into_iter()
        .map(|(name, keys)| group(Some(name), keyboard_rows(keys)).into_any_element())
        .collect(),
        Pane::About => about_settings(app, ctx),
    };
    let body = column(28.)
        .w_full()
        .max_w(px(720.))
        .child(
            column(6.)
                .child(ui::text(current.name(), 26., theme::HEAVY))
                .child(ui::text(current.summary(), 14., theme::BODY).text_color(c.muted)),
        )
        .child(column(28.).children(body));
    let body = ui::scrollable(
        "page:settings",
        div().w_full().pr(px(16.)).pb(px(72.)).child(body),
    )
    .flex_1()
    .min_w_0()
    .h_full();
    let page = column(28.)
        .size_full()
        .max_w(px(CONTENT_MAX))
        .pt(px(12.))
        .pr(px(20.))
        .pl(px(36.))
        .child(ui::text("Settings", 38., theme::BLACK))
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(36.))
                .flex_1()
                .min_h_0()
                .w_full()
                .child(nav)
                .child(body),
        );
    div()
        .size_full()
        .flex()
        .justify_center()
        .child(page)
        .into_any_element()
}

/// A line of small print under a pane's settings, after an icon.
/// `top` keeps the icon by the first line, for a note that runs over a few.
fn note(
    glyph: char,
    glyph_color: Color,
    line: impl Into<SharedString>,
    ink: Color,
    top: bool,
) -> AnyElement {
    row(10.)
        .when(top, |r| r.items_start())
        .px(px(4.))
        .child(ui::icon(glyph, 14.).text_color(glyph_color))
        .child(
            ui::text(line, 13., theme::BODY)
                .text_color(ink)
                .flex_1()
                .min_w_0(),
        )
        .into_any_element()
}

/// A pill button with a label, as Change and Manage.
fn small_button(
    id: &'static str,
    style: impl Fn(ui::Status) -> ui::Look,
    label: &'static str,
    msg: Option<Message>,
) -> gpui::Stateful<gpui::Div> {
    ui::button(id, style, msg.map(send))
        .px(px(16.))
        .py(px(7.))
        .gap(px(8.))
        .child(ui::text(label, 13., theme::SEMI))
}

fn reading_settings(app: &App) -> Vec<AnyElement> {
    let r = &app.prefs.reader;
    let choice = |id: &'static str, label: &'static str, on: bool, change: Pref| {
        seg_text(id, label, on, Message::Pref(change))
    };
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
                        choice("mode-strip", "Strip", !pages, Pref::Mode(Mode::Strip)),
                        choice("mode-pages", "Pages", pages, Pref::Mode(Mode::Pages)),
                    ]),
                )
                .into_any_element(),
                setting(
                    "Page order",
                    "Manga reads right to left.",
                    segmented(vec![
                        choice(
                            "order-rtl",
                            "Right to left",
                            r.right_to_left,
                            Pref::RightToLeft(true),
                        ),
                        choice(
                            "order-ltr",
                            "Left to right",
                            !r.right_to_left,
                            Pref::RightToLeft(false),
                        ),
                    ]),
                )
                .into_any_element(),
                setting(
                    "Two pages side by side",
                    if pages {
                        "Like an open book. The first page stays alone."
                    } else {
                        "Used when showing pages. The first page stays alone."
                    },
                    switch(
                        "two-pages",
                        r.two_pages,
                        send_with(|on| Message::Pref(Pref::TwoPages(on))),
                    ),
                )
                .into_any_element(),
                setting(
                    "Page size",
                    in_pages,
                    segmented(vec![
                        choice("fit-page", "Fit", r.fit == Fit::Page, Pref::Fit(Fit::Page)),
                        choice(
                            "fit-width",
                            "Width",
                            r.fit == Fit::Width,
                            Pref::Fit(Fit::Width),
                        ),
                        choice(
                            "fit-height",
                            "Height",
                            r.fit == Fit::Height,
                            Pref::Fit(Fit::Height),
                        ),
                        choice(
                            "fit-original",
                            "Original",
                            r.fit == Fit::Original,
                            Pref::Fit(Fit::Original),
                        ),
                    ]),
                )
                .into_any_element(),
                setting(
                    "Go on to the next chapter",
                    "In the strip, the next chapter starts under the one you finish, and \
                     scrolling up goes back into the one before. In pages, turning past the \
                     last page opens the next chapter.",
                    switch(
                        "continuous",
                        r.continuous,
                        send_with(|on| Message::Pref(Pref::Continuous(on))),
                    ),
                )
                .into_any_element(),
            ],
        )
        .into_any_element(),
        group(
            Some("Look"),
            vec![
                setting(
                    "Behind the pages",
                    "Look is the background of the look you picked. Black hides the window's \
                     edges; white suits pages with white margins.",
                    segmented(vec![
                        choice(
                            "backdrop-look",
                            "Look",
                            r.backdrop == Backdrop::Ink,
                            Pref::Backdrop(Backdrop::Ink),
                        ),
                        choice(
                            "backdrop-black",
                            "Black",
                            r.backdrop == Backdrop::Black,
                            Pref::Backdrop(Backdrop::Black),
                        ),
                        choice(
                            "backdrop-grey",
                            "Grey",
                            r.backdrop == Backdrop::Gray,
                            Pref::Backdrop(Backdrop::Gray),
                        ),
                        choice(
                            "backdrop-white",
                            "White",
                            r.backdrop == Backdrop::Paper,
                            Pref::Backdrop(Backdrop::Paper),
                        ),
                    ]),
                )
                .into_any_element(),
            ],
        )
        .into_any_element(),
        group(
            Some("Novels"),
            vec![
                setting(
                    "Show novels as",
                    "One long column to scroll, or pages to turn as in a book.",
                    segmented(vec![
                        choice(
                            "novel-strip",
                            "Scroll",
                            app.prefs.text.mode == Mode::Strip,
                            Pref::NovelMode(Mode::Strip),
                        ),
                        choice(
                            "novel-pages",
                            "Pages",
                            app.prefs.text.mode == Mode::Pages,
                            Pref::NovelMode(Mode::Pages),
                        ),
                    ]),
                )
                .into_any_element(),
            ],
        )
        .into_any_element(),
        note(
            icon::SLIDERS,
            colors().faint,
            "Brightness, colour, click zones, a novel's font and voice and the rest are in the \
             reader: press o while reading.",
            colors().faint,
            false,
        ),
    ]
}

fn appearance_settings(app: &App) -> Vec<AnyElement> {
    let c = colors();
    let mut out = vec![
        look_cards(app, true),
        crate::welcome::preview(),
        look_switches(app),
    ];
    if let Err(e) = &app.theme_status {
        out.push(note(
            icon::ALERT,
            c.danger,
            format!("Showing hon's own colours: {e}"),
            c.muted,
            false,
        ));
    }
    if let Some(places) = &app.places {
        out.push(note(
            icon::INFO,
            c.faint,
            format!(
                "Your own colours go in {}. matugen, wallust, tinty and Stylix can write it \
                 from the templates in hon's contrib/themes.",
                hon::config::collapse_home(&places.hon_config.join("theme.toml"))
            ),
            c.faint,
            true,
        ));
    }
    out
}

/// A look's colors in small: its sidebar, two lines of text, the accent and a card.
fn swatch(p: Palette) -> AnyElement {
    let block =
        |c: Color, w: f32, h: f32, r: f32| div().flex_none().w(px(w)).h(px(h)).rounded(px(r)).bg(c);
    let lines = column(6.)
        .flex_1()
        .p(px(10.))
        .child(block(p.text, 52., 6., 3.))
        .child(block(p.muted, 74., 5., 2.5))
        .child(div().flex_1())
        .child(
            row(5.)
                .child(block(p.accent, 34., 13., 6.5))
                .child(block(p.surface, 24., 13., 6.5)),
        );
    div()
        .flex()
        .flex_row()
        .w_full()
        .h(px(74.))
        .flex_none()
        .overflow_hidden()
        .rounded(px(10.))
        .border_1()
        .border_color(p.line)
        .bg(p.bg)
        // gpui clips to a square, so the sidebar's corners are rounded itself.
        .child(
            div()
                .w(px(20.))
                .h_full()
                .flex_none()
                .rounded_l(px(9.))
                .bg(p.deep),
        )
        .child(lines)
        .into_any_element()
}

/// A card to pick from in [`look_cards`]. The outline is drawn inside the padding, as iced
/// drew it, so picking a card doesn't move what's in it.
fn look_card(
    id: impl Into<gpui::ElementId>,
    on: bool,
    msg: Option<Message>,
    top: AnyElement,
    name: impl Into<SharedString>,
    label: impl Into<SharedString>,
    label_color: Color,
) -> AnyElement {
    let edge = if on { 2. } else { 1. };
    ui::button(id, theme::choice(on), msg.map(send))
        .flex_1()
        .min_w_0()
        .flex_col()
        .items_stretch()
        .gap(px(6.))
        .p(px(10. - edge))
        .child(top)
        .child(ui::text(name, 14., theme::BOLD))
        .child(ui::text(label, 12., theme::BODY).text_color(label_color))
        .into_any_element()
}

/// The looks to pick from, three to a row. `marked` outlines the one in use; the welcome
/// leaves it off until one's been picked.
pub fn look_cards(app: &App, marked: bool) -> AnyElement {
    let c = colors();
    let mut cards: Vec<AnyElement> = Vec::new();
    for (i, choice) in app.themes.iter().enumerate() {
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
        cards.push(look_card(
            ("look", i),
            on,
            choice
                .read
                .is_ok()
                .then(|| Message::Theme(choice.source.clone())),
            swatch,
            choice.source.name(),
            label,
            label_color,
        ));
    }
    let folder = div()
        .h(px(74.))
        .flex()
        .items_center()
        .justify_center()
        .child(ui::icon(icon::FOLDER, 20.).text_color(c.muted))
        .into_any_element();
    cards.push(look_card(
        "look-scheme",
        false,
        Some(Message::PickScheme),
        folder,
        "base16 scheme",
        "Pick a .yaml file",
        c.faint,
    ));
    let mut grid = column(12.).w_full();
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let mut line = div().flex().flex_row().w_full().gap(px(12.));
        for _ in 0..3 {
            line = line.child(match cards.next() {
                Some(card) => card,
                // As wide as a card: flex shares out what's left after each one's padding.
                None => div().flex_1().p(px(10.)).into_any_element(),
            });
        }
        grid = grid.child(line);
    }
    grid.into_any_element()
}

/// Series colours, and glass on macOS.
pub fn look_switches(app: &App) -> AnyElement {
    let mut rows = vec![
        setting(
            "Series colours from covers",
            "Each series brings its cover's colour to its page and the reader.",
            switch(
                "cover-colors",
                app.prefs.cover_colors,
                send_with(|on| Message::Pref(Pref::CoverColors(on))),
            ),
        )
        .into_any_element(),
    ];
    if cfg!(target_os = "macos") {
        rows.push(
            setting(
                "Glass window",
                "The desktop shows through the whole window, blurred.",
                switch(
                    "glass",
                    app.prefs.glass,
                    send_with(|on| Message::Pref(Pref::Glass(on))),
                ),
            )
            .into_any_element(),
        );
    }
    group(None, rows).into_any_element()
}

/// Where comics are read from and downloads go: `library` and the download keys of
/// `config.toml`, which the terminal app reads too; and AniList artwork.
fn library_settings(app: &App) -> Vec<AnyElement> {
    let c = colors();
    let mut out = Vec::new();
    if let Some(config) = app.config() {
        let mut folders: Vec<AnyElement> = Vec::new();
        for (i, dir) in config.library.iter().enumerate() {
            let remove = ui::button(
                ("remove-folder", i),
                theme::round_icon(false),
                Some(send(Message::RemoveFolder(i))),
            )
            .p(px(7.))
            .child(ui::icon(icon::CLOSE, 14.));
            folders.push(folder_row(dir, tip(remove, "Stop reading this folder")));
        }
        if folders.is_empty() {
            folders.push(
                div()
                    .py(px(16.))
                    .child(
                        ui::text(
                            "No folders yet. Each folder in one becomes a series, its comic \
                             files and image folders the chapters.",
                            13.,
                            theme::BODY,
                        )
                        .text_color(c.muted),
                    )
                    .into_any_element(),
            );
        }
        folders.push(
            div()
                .flex()
                .py(px(8.))
                .child(
                    ui::button(
                        "add-folder",
                        theme::ghost,
                        Some(send(Message::PickFolder(Folder::Library))),
                    )
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(10.))
                    .child(ui::icon(icon::FOLDER_PLUS, 15.).text_color(c.accent))
                    .child(ui::text("Add folder", 14., theme::SEMI).text_color(c.text)),
                )
                .into_any_element(),
        );
        out.push(group(Some("Library folders"), folders).into_any_element());

        let format = config.format;
        let choose = |id: &'static str, label: &'static str, f: Format| {
            seg_text(id, label, format == f, Message::Config(Setting::Format(f)))
        };
        let change = small_button(
            "change-downloads",
            theme::secondary,
            "Change",
            Some(Message::PickFolder(Folder::Downloads)),
        );
        out.push(
            group(
                Some("Downloads"),
                vec![
                    setting(
                        "Save to",
                        hon::config::collapse_home(&config.download_dir),
                        change,
                    )
                    .into_any_element(),
                    setting(
                        "Format",
                        "PDF and CBZ open in most comic readers.",
                        segmented(vec![
                            choose("format-pdf", "PDF", Format::Pdf),
                            choose("format-cbz", "CBZ", Format::Cbz),
                            choose("format-images", "Images", Format::Images),
                        ]),
                    )
                    .into_any_element(),
                ],
            )
            .into_any_element(),
        );
    }
    out.push(
        group(
            Some("Updates"),
            vec![
                setting(
                    "Look for new chapters when hon starts",
                    "At most once an hour. Updates can look any time.",
                    switch(
                        "check-on-start",
                        app.prefs.check_on_start,
                        send_with(|on| Message::Pref(Pref::CheckOnStart(on))),
                    ),
                )
                .into_any_element(),
            ],
        )
        .into_any_element(),
    );
    out.push(
        group(
            Some("Artwork"),
            vec![
                setting(
                    "Look up artwork on AniList",
                    "Covers, banners, descriptions and trending, kept on disk.",
                    switch(
                        "covers",
                        app.prefs.covers,
                        send_with(|on| Message::Pref(Pref::Covers(on))),
                    ),
                )
                .into_any_element(),
            ],
        )
        .into_any_element(),
    );
    out
}

/// A library folder: its icon and path, with `end` at the row's end.
fn folder_row(dir: &std::path::Path, end: impl IntoElement) -> AnyElement {
    row(14.)
        .py(px(10.))
        .child(ui::icon(icon::FOLDER, 15.).text_color(colors().muted))
        .child(
            ui::text(hon::config::collapse_home(dir), 14., theme::BODY)
                .flex_1()
                .min_w_0(),
        )
        .child(end)
        .into_any_element()
}

fn window_settings(app: &App) -> Vec<AnyElement> {
    vec![
        group(
            None,
            vec![
                setting(
                    "Read in tabs",
                    "Each series you read gets a tab, and the tabs open again next time.",
                    switch(
                        "tabs",
                        app.prefs.tabs,
                        send_with(|on| Message::Pref(Pref::Tabs(on))),
                    ),
                )
                .into_any_element(),
                setting(
                    "Use one window",
                    "Opening hon or a comic again goes to the open window. Applies after a \
                     restart.",
                    switch(
                        "one-window",
                        app.prefs.one_window,
                        send_with(|on| Message::Pref(Pref::OneWindow(on))),
                    ),
                )
                .into_any_element(),
            ],
        )
        .into_any_element(),
    ]
}

/// A pill button with an icon before its label.
fn icon_button(
    id: &'static str,
    style: impl Fn(ui::Status) -> ui::Look,
    glyph: char,
    label: &'static str,
    msg: Option<Message>,
) -> gpui::Stateful<gpui::Div> {
    ui::button(id, style, msg.map(send))
        .px(px(16.))
        .py(px(7.))
        .gap(px(8.))
        .child(ui::icon(glyph, 14.))
        .child(ui::text(label, 13., theme::SEMI))
}

/// Logging in to AniList and out, and which entry each library series is: what `hon login`,
/// `hon logout` and `hon track` do.
fn tracking_settings(app: &App, ctx: &Ctx) -> Vec<AnyElement> {
    let page = app.tracking();
    let mut out = Vec::new();
    if let Some(status) = tracking_status(page) {
        out.push(status);
    }
    let Some(t) = &ctx.tracking else {
        out.push(group(Some("AniList"), login_rows(page)).into_any_element());
        return out;
    };
    let log_out = icon_button(
        "log-out",
        theme::secondary,
        icon::LOG_OUT,
        "Log out",
        Some(Message::Tracking(TrackingMsg::LogOut)),
    );
    let sync = icon_button(
        "sync",
        theme::secondary,
        icon::REFRESH,
        if page.syncing {
            "Syncing…"
        } else {
            "Sync now"
        },
        (!page.syncing).then_some(Message::Tracking(TrackingMsg::Sync)),
    );
    out.push(
        group(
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
                )
                .into_any_element(),
                setting(
                    "Library and list",
                    "Manga and novels on your AniList list join the library, and library series with an \
                     entry go on your list. hon does this when it starts. A series you take \
                     out of the library stays out.",
                    sync,
                )
                .into_any_element(),
            ],
        )
        .into_any_element(),
    );
    out
}

/// What came of the last thing done on the Tracking pane.
fn tracking_status(page: &crate::tracking::Page) -> Option<AnyElement> {
    let c = colors();
    let (glyph, color, message) = match (&page.error, &page.notice) {
        (Some(e), _) => (icon::ALERT, c.danger, e.clone()),
        (None, Some(n)) => (icon::CIRCLE_CHECK, c.accent, n.clone()),
        (None, None) => return None,
    };
    Some(
        theme::fill(alpha(color, 0.1), 10.)
            .on(row(12.))
            .w_full()
            .px(px(16.))
            .py(px(12.))
            .child(ui::icon(glyph, 16.).text_color(color))
            .child(ui::text(message, 13., theme::BODY).flex_1().min_w_0())
            .into_any_element(),
    )
}

/// Logging in: a button, then where to paste the token AniList shows.
fn login_rows(page: &crate::tracking::Page) -> Vec<AnyElement> {
    if !page.pasting {
        let log_in = ui::button(
            "log-in",
            theme::primary,
            Some(send(Message::Tracking(TrackingMsg::LogIn))),
        )
        .px(px(16.))
        .py(px(7.))
        .gap(px(8.))
        .child(ui::icon(icon::LOG_IN, 14.))
        .child(ui::text("Log in", 13., theme::BOLD));
        return vec![
            setting(
                "Not logged in",
                "Log in and the chapters you read go to your AniList list, where Mihon and \
                 other apps see them.",
                log_in,
            )
            .into_any_element(),
        ];
    }
    let open_again = icon_button(
        "open-again",
        theme::secondary,
        icon::EXTERNAL,
        "Open again",
        Some(Message::Tracking(TrackingMsg::OpenPage)),
    );
    let input = ui::text_input(crate::tracking::TOKEN_INPUT, &page.token, "Token")
        .secure(true)
        .on_input(send_with(|t| Message::Tracking(TrackingMsg::Token(t))))
        .on_submit(send(Message::Tracking(TrackingMsg::Check)))
        .look(theme::search)
        .font(theme::BODY, 13.)
        .px(px(12.))
        .py(px(8.))
        .flex_1()
        .min_w_0();
    let ready = !page.checking && !page.token.trim().is_empty();
    let save = ui::button(
        "check-token",
        theme::primary,
        ready.then(|| send(Message::Tracking(TrackingMsg::Check))),
    )
    .px(px(16.))
    .py(px(8.))
    .child(ui::text(
        if page.checking {
            "Checking…"
        } else {
            "Log in"
        },
        13.,
        theme::BOLD,
    ));
    let cancel = ui::button(
        "cancel-log-in",
        theme::ghost,
        Some(send(Message::Tracking(TrackingMsg::CancelLogIn))),
    )
    .px(px(12.))
    .py(px(8.))
    .child(ui::text("Cancel", 13., theme::SEMI));
    vec![
        setting(
            "Approve hon on AniList",
            "AniList opened in your browser. Approve hon there, then paste the token it \
             shows here.",
            open_again,
        )
        .into_any_element(),
        row(8.)
            .py(px(15.))
            .child(input)
            .child(save)
            .child(cancel)
            .into_any_element(),
    ]
}

/// The keys of `config.toml` only the terminal app uses.
fn terminal_settings(app: &App) -> Vec<AnyElement> {
    let Some(config) = app.config() else {
        return Vec::new();
    };
    let reader = config.reader;
    let draft = app.viewer_draft();
    let saved = config.viewer.as_deref().unwrap_or_default();
    let viewer = draft.trim().to_string();
    let save = Message::Config(Setting::Viewer((!viewer.is_empty()).then_some(viewer)));
    let input = ui::text_input("viewer", draft, "System default")
        .on_input(send_with(Message::ViewerDraft))
        .on_submit(send(save.clone()))
        .look(theme::search)
        .font(theme::BODY, 13.)
        .px(px(12.))
        .py(px(8.))
        .w(px(260.))
        .flex_none();
    let viewer_row = row(8.)
        .flex_none()
        .child(input)
        .when(draft.trim() != saved, |r| {
            r.child(
                ui::button("save-viewer", theme::primary, Some(send(save)))
                    .px(px(14.))
                    .py(px(7.))
                    .child(ui::text("Save", 13., theme::BOLD)),
            )
        });
    vec![
        group(
            None,
            vec![
                setting(
                    "Open chapters in",
                    "Where Enter on a chapter, and hon read, open it.",
                    segmented(vec![
                        seg_text(
                            "reader-terminal",
                            "hon's reader",
                            reader == Reader::Terminal,
                            Message::Config(Setting::Reader(Reader::Terminal)),
                        ),
                        seg_text(
                            "reader-viewer",
                            "Viewer",
                            reader == Reader::Viewer,
                            Message::Config(Setting::Reader(Reader::Viewer)),
                        ),
                    ]),
                )
                .into_any_element(),
                setting(
                    "Viewer",
                    "A command, like hon-gui or open -a YACReader.",
                    viewer_row,
                )
                .into_any_element(),
                setting(
                    "Search suggestions",
                    "Titles from AniList and MangaDex as you type.",
                    switch(
                        "suggestions",
                        config.suggestions,
                        send_with(|on| Message::Config(Setting::Suggestions(on))),
                    ),
                )
                .into_any_element(),
            ],
        )
        .into_any_element(),
    ]
}

/// The shortcuts, what each does on the left and its keys as keycaps on the right.
fn keyboard_rows(keys: &'static [(&str, &str)]) -> Vec<AnyElement> {
    let c = colors();
    keys.iter()
        .map(|(keys, what)| {
            let mut caps = row(6.).flex_none();
            for (i, key) in keys.split(", ").enumerate() {
                if i > 0 {
                    caps = caps.child(ui::text("or", 12., theme::BODY).text_color(c.faint));
                }
                caps = caps.child(
                    // iced drew the keycap's outline over its padding; gpui's takes a point.
                    theme::keycap()
                        .on(div())
                        .px(px(7.))
                        .py(px(2.))
                        .child(ui::text(key.to_string(), 12., theme::BOLD).whitespace_nowrap()),
                );
            }
            row(16.)
                .py(px(10.))
                .child(ui::text(*what, 14., theme::BODY).flex_1().min_w_0())
                .child(caps)
                .into_any_element()
        })
        .collect()
}

/// The newer hon there is, what to do about it, and whether hon looks for one by itself.
fn version_settings(app: &App) -> AnyElement {
    let button = |id, style: fn(ui::Status) -> ui::Look, label, msg: Option<VersionMsg>| {
        small_button(id, style, label, msg.map(Message::NewVersion))
    };
    let whats_new = || {
        button(
            "whats-new",
            theme::ghost,
            "What's new",
            Some(VersionMsg::Page),
        )
    };
    let act = |label, msg| button("new-version", theme::primary, label, msg);
    let end = row(8.).flex_none();
    let check = |on: bool| {
        let msg = on.then_some(VersionMsg::Check);
        button("check-version", theme::secondary, "Check now", msg)
    };
    let (status, end) = match &app.new_version {
        State::Unknown => (String::new(), end.child(check(true))),
        State::Checking => ("Checking…".to_string(), end.child(check(false))),
        State::Newest => (
            "You have the newest version.".to_string(),
            end.child(check(true)),
        ),
        State::Failed(e) => (format!("Couldn't check: {e}"), end.child(check(true))),
        State::Available(r) if r.download.is_some() => (
            format!("hon {} is out.", r.version),
            end.child(whats_new())
                .child(act("Update", Some(VersionMsg::Install))),
        ),
        State::Available(r) => (
            format!(
                "hon {} is out. hon can't replace itself where it is, so get it from its page.",
                r.version
            ),
            end.child(act("Open page", Some(VersionMsg::Page))),
        ),
        State::Installing(r, percent) => (
            format!("Installing hon {}: {percent}%", r.version),
            end.child(whats_new()).child(act("Update", None)),
        ),
        State::Installed(r, _) => (
            format!("hon {} is ready. It starts when you restart.", r.version),
            end.child(whats_new())
                .child(act("Restart", Some(VersionMsg::Restart))),
        ),
    };
    group(
        None,
        vec![
            setting(&format!("hon {}", new_version::VERSION), status, end).into_any_element(),
            setting(
                "Look for a new version when hon starts",
                "Asks GitHub for the newest release. Nothing installs until you say so.",
                switch(
                    "check-version-on-start",
                    app.prefs.check_version,
                    send_with(|on| Message::Pref(Pref::CheckVersion(on))),
                ),
            )
            .into_any_element(),
        ],
    )
    .into_any_element()
}

fn about_settings(app: &App, ctx: &Ctx) -> Vec<AnyElement> {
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
    let tracking = match &ctx.tracking {
        Some(t) => format!("Logged in to AniList as {}.", t.login.name),
        None => "Not logged in to AniList.".to_string(),
    };
    let data = app
        .data_dir()
        .map(hon::config::collapse_home)
        .unwrap_or_default();
    let mut out = Vec::new();
    if new_version::ENABLED {
        out.push(version_settings(app));
    }
    out.push(
        group(
            None,
            vec![
                setting(
                    "Sources",
                    installed,
                    small_button(
                        "manage-sources",
                        theme::secondary,
                        "Manage",
                        Some(Message::Nav(Screen::Sources)),
                    ),
                )
                .into_any_element(),
                setting(
                    "Tracking",
                    tracking,
                    small_button(
                        "manage-tracking",
                        theme::secondary,
                        "Manage",
                        Some(Message::SettingsPane(Pane::Tracking)),
                    ),
                )
                .into_any_element(),
                setting("Your data", data, div()).into_any_element(),
                setting(
                    "Setup",
                    "Go through the welcome again: look, reading, folders and sources.",
                    small_button(
                        "run-setup",
                        theme::secondary,
                        "Run setup",
                        Some(Message::RunWelcome),
                    )
                    .py(px(8.)),
                )
                .into_any_element(),
            ],
        )
        .into_any_element(),
    );
    if !new_version::ENABLED {
        let version = format!("version {}", new_version::VERSION);
        out.push(
            row(10.)
                .px(px(4.))
                .child(ui::text("hon", 18., theme::BLACK))
                .child(ui::text(version, 13., theme::BODY).text_color(colors().faint))
                .into_any_element(),
        );
    }
    out
}
