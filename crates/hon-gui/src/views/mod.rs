//! Everything but the reader: the shell (sidebar, top bar, tab strip, notes, help), home,
//! discover, library, history, a series, updates, downloads and settings.
//!
//! A view is a plain function of the app's state, `fn(&App, …) -> AnyElement`; its
//! controls send messages with `crate::send(Message::…)`. The shell's parts are cached
//! entities (see [`shell`]); everything else is drawn again after each message.

use gpui::{AnyElement, IntoElement, ParentElement, SharedString, Styled, div, px};

use crate::theme::{self, colors, icon};
use crate::ui;
use crate::{App, Message, Screen, send};

pub mod categories;
pub mod common;
pub mod discover;
pub mod downloads;
pub mod history;
pub mod home;
pub mod library;
pub mod series;
pub mod settings;
pub mod shell;
pub mod updates;

pub use categories::category_popup;
pub use discover::discover;
pub use downloads::downloads;
pub use history::history;
pub use home::home;
pub use library::library;
pub use series::{link_popup, series};
pub use settings::{Pane, settings};
pub use updates::updates;

pub const CONTENT_MAX: f32 = 1360.0;
pub const SIDEBAR_W: f32 = 244.0;
pub const CARD_W: f32 = 172.0;
/// Covers are drawn at AniList's 1:1.42 ratio.
pub const COVER_RATIO: f32 = 1.42;
pub const HERO_H: f32 = 430.0;
/// How tall the band under a header's artwork is, over glass.
pub const GLASS_BLEND: f32 = 90.0;
/// Room for the window buttons, which sit over the content on macOS.
pub const TITLEBAR: f32 = if cfg!(target_os = "macos") { 30.0 } else { 0.0 };
/// How much of a description shows before "More".
pub const SYNOPSIS: usize = 360;

/// Chapters the Download menu on a series' page queues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Batch {
    /// The next this many unread chapters, from where reading is.
    Next(usize),
    Unread,
    All,
    /// Those on disk already, which only an export wants.
    Downloaded,
}

impl Batch {
    pub const MENU: [Batch; 5] = [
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
            Batch::Downloaded => write!(f, "Downloaded chapters"),
        }
    }
}

/// A source in the series' source picker.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceChoice(pub hon_core::model::SourceId);

impl std::fmt::Display for SourceChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.name())
    }
}

pub fn failed_to_start(error: &str) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            common::column(10.)
                .max_w(px(560.))
                .child(ui::text("hon couldn't start", 30., theme::BLACK))
                .child(
                    ui::text(SharedString::from(error.to_string()), 14., theme::BODY)
                        .text_color(colors().muted),
                ),
        )
        .into_any_element()
}

pub fn no_sources() -> AnyElement {
    let add = ui::button(
        "add-repo",
        theme::primary,
        Some(send(Message::Nav(Screen::Sources))),
    )
    .px(px(26.))
    .py(px(12.))
    .gap(px(9.))
    .child(ui::icon(icon::PUZZLE, 15.))
    .child(ui::text("Add a source repo", 15., theme::BOLD));
    common::scroll_page(
        "page:no-sources",
        common::column(12.)
            .py(px(60.))
            .child(ui::text("Add a source to start", 36., theme::BLACK))
            .child(
                ui::text(
                    "No sources are installed. Add a repo, then install sources from it.",
                    15.,
                    theme::BODY,
                )
                .text_color(colors().muted),
            )
            .child(
                ui::text(
                    "Sources come from plugin repos other people maintain. hon shows what they find.",
                    13.,
                    theme::BODY,
                )
                .text_color(colors().faint),
            )
            .child(div().py(px(12.)).flex().child(add)),
    )
}

/// A series about to be read: its cover on the reader's backdrop while the sources say
/// which chapters there are, in place of the chapter list it would flash past.
pub fn opening(app: &App, tab: &crate::Tab) -> AnyElement {
    let c = colors();
    let (kind, title) = (tab.series.series.kind(), &tab.series.series.title);
    let back = ui::button(
        "show-chapters",
        theme::ghost,
        Some(send(Message::ShowChapters)),
    )
    .px(px(14.))
    .py(px(7.))
    .child(ui::text("Show chapters", 13., theme::SEMI));
    theme::page()
        .on(div())
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            common::column(14.)
                .max_w(px(520.))
                .items_center()
                .child(
                    theme::shadow(10.).on(div()).child(
                        common::cover(app, kind, title, 40., 10.)
                            .w(px(132.))
                            .h(px(188.)),
                    ),
                )
                .child(ui::text(SharedString::from(title.clone()), 22., theme::HEAVY).text_center())
                .child(
                    ui::text("Finding the chapter on your sources…", 14., theme::BODY)
                        .text_color(c.muted),
                )
                .child(back),
        )
        .into_any_element()
}
