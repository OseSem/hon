//! Settings: a list of panes on the left, the pane picked on the right.
//!
//! Phase B ports the panes; until then the screen shows its name. The iced version is in
//! git (`crates/hon-gui/src/views.rs` on main: `settings` and the `*_settings` functions,
//! `look_cards`, `swatch`, `folder_row`, `login_rows`, `poster_card`, `keyboard_rows`).
//! `common::setting`, `group` and `switch` are ported.

use gpui::{AnyElement, IntoElement};
use hon::commands::Ctx;

use super::common::placeholder;
use crate::App;
use crate::theme::icon;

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

    pub fn name(self) -> &'static str {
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

    pub fn glyph(self) -> char {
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

    pub fn summary(self) -> &'static str {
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

pub fn settings(_app: &App, _ctx: &Ctx) -> AnyElement {
    placeholder("Settings").into_any_element()
}
