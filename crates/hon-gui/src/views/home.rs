//! Home: the series read last over its artwork, the ones half read, what's trending, and
//! what was read lately. With nothing read yet, it's Discover.

use gpui::{AnyElement, IntoElement, ParentElement, SharedString, Styled, div, px, relative};
use hon_core::db::LibraryEntry;
use hon_core::model::Kind;

use super::common::{
    Rows, backdrop, card, card_height, column, content_width, cover, cover_color, cover_grid,
    entry_card, entry_progress, entry_status, fluid_grid, ghost_button, heading, library_button,
    meter, padded, place_in, place_mid, relative as ago, row, source_name,
};
use super::{CARD_W, COVER_RATIO, discover};
use crate::theme::{self, colors, icon};
use crate::ui;
use crate::{App, Message, Screen, send};

pub fn home(app: &App) -> AnyElement {
    let Some((first, rest)) = app.library.split_first() else {
        return discover(app);
    };
    let mut body = column(44.);
    let reading: Vec<&LibraryEntry> = rest
        .iter()
        .filter(|e| !e.progress.read && e.progress.last_page.is_some())
        .collect();
    if !reading.is_empty() {
        let tiles = reading.into_iter().take(6).map(|e| tile(app, e)).collect();
        body = body.child(
            column(16.)
                .child(heading(None, "Jump back in"))
                .child(fluid_grid(
                    content_width(app),
                    340.,
                    14.,
                    Rows::Shrink,
                    tiles,
                )),
        );
    }
    if !app.trending.is_empty() {
        body = body.child(trending_row(app, Kind::Manga));
    }
    if !app.trending_novels.is_empty() && app.reads_novels() {
        body = body.child(trending_row(app, Kind::Novel));
    }
    // `app.library` is everything read, in the library or not: History's list.
    let mut header = heading(None, "Recently read");
    if rest.len() > 12 {
        header = header.child(ghost_button(
            "recent-all",
            "Show all",
            send(Message::Nav(Screen::History)),
        ));
    }
    let cards = app
        .library
        .iter()
        .take(12)
        .map(|e| entry_card(app, e))
        .collect();
    body = body.child(column(16.).child(header).child(cover_grid(app, cards)));
    ui::scrollable(
        "page:home",
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(hero(app, first))
            .child(div().w_full().flex().justify_center().child(padded(body))),
    )
    .size_full()
    .into_any_element()
}

fn hero(app: &App, e: &LibraryEntry) -> AnyElement {
    let c = colors();
    let (kind, title) = (e.series.kind(), &e.series.title);
    let color = theme::vivid(cover_color(app, kind, title));
    let where_ = match e.progress.read {
        true => format!("You finished {}", place_mid(e.chapter)),
        false => place_in(kind, e.chapter, &e.progress),
    };
    let mut when = format!("Last read {}", ago(e.progress.updated_at));
    if let Some(source) = &e.progress.source {
        when += &format!(" on {}", source_name(app, source));
    }
    let mut info = column(10.)
        .max_w(px(760.))
        .child(
            row(8.)
                .child(ui::icon(icon::BOOK, 15.).text_color(c.accent))
                .child(ui::text("Continue reading", 13., theme::BOLD).text_color(c.accent)),
        )
        .child(
            ui::text(SharedString::from(title.clone()), 52., theme::BLACK)
                .line_height(relative(1.02)),
        )
        .child(ui::text(where_, 17., theme::SEMI));
    if let (false, Some(p), Some(n)) =
        (e.progress.read, e.progress.last_page, e.progress.page_count)
    {
        info = info.child(div().max_w(px(360.)).child(meter(p + 1, n, color, 5.)));
    }
    info = info.child(ui::text(when, 13., theme::BODY).text_color(c.muted));
    let id = e.series.id;
    let actions = row(10.)
        .child(
            ui::button(
                "continue",
                theme::primary,
                Some(send(Message::OpenEntry { id, read: true })),
            )
            .px(px(26.))
            .py(px(12.))
            .gap(px(9.))
            .child(ui::icon(icon::PLAY, 15.))
            .child(ui::text("Continue", 15., theme::BOLD)),
        )
        .child(
            ui::button(
                "chapters",
                theme::secondary,
                Some(send(Message::OpenEntry { id, read: false })),
            )
            .px(px(22.))
            .py(px(12.))
            .child(ui::text("Chapters", 15., theme::BOLD)),
        )
        .child(library_button(app, id));
    let content = div().size_full().flex().flex_col().justify_end().child(
        div()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(32.))
            .child(
                theme::shadow(10.).on(div()).flex_none().child(
                    cover(app, kind, title, 56., 10.)
                        .w(px(168.))
                        .h(px(168. * COVER_RATIO)),
                ),
            )
            .child(column(22.).flex_1().min_w_0().child(info).child(actions)),
    );
    backdrop(app, kind, title, content).into_any_element()
}

/// A wide card for a series in progress: cover, where reading is, and a meter.
fn tile(app: &App, e: &LibraryEntry) -> AnyElement {
    let c = colors();
    let (kind, title) = (e.series.kind(), &e.series.title);
    let color = theme::vivid(cover_color(app, kind, title));
    let mut words = column(3.)
        .flex_1()
        .min_w_0()
        .child(
            ui::text(SharedString::from(title.clone()), 15., theme::BOLD)
                .whitespace_nowrap()
                .overflow_hidden(),
        )
        .child(ui::text(entry_status(e), 12., theme::BODY).text_color(c.muted));
    if let Some((done, total)) = entry_progress(e) {
        words = words
            .child(div().h(px(6.)))
            .child(meter(done, total, color, 4.));
    }
    let play = theme::fill(c.accent, 100.)
        .on(div())
        .size(px(38.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(ui::icon(icon::PLAY, 15.).text_color(c.on_accent));
    ui::button(
        ("tile", e.series.id as u64),
        theme::tile,
        Some(send(Message::OpenEntry {
            id: e.series.id,
            read: true,
        })),
    )
    .w_full()
    .p(px(12.))
    .gap(px(14.))
    .overflow_hidden()
    .child(
        cover(app, kind, title, 20., 6.)
            .w(px(56.))
            .h(px(56. * COVER_RATIO)),
    )
    .child(words)
    .child(play)
    .into_any_element()
}

fn trending_row(app: &App, kind: Kind) -> AnyElement {
    let (id, label, trends) = match kind {
        Kind::Manga => ("trend", "Trending now", &app.trending),
        Kind::Novel => ("trend-novel", "Trending novels", &app.trending_novels),
    };
    let cards = trends.iter().take(16).enumerate().map(|(i, t)| {
        div()
            .w(px(CARD_W + 16.))
            .h(px(card_height()))
            .flex_none()
            .child(card(
                app,
                (id, i),
                (kind, &t.title),
                trend_note(app, kind, &t.title),
                None,
                Message::SearchFor(t.title.clone()),
                None,
            ))
    });
    column(12.)
        .child(heading(Some(icon::FLAME), label).child(ghost_button(
            SharedString::from(format!("{id}-all")),
            "Show all",
            send(Message::Nav(Screen::Discover)),
        )))
        .child(
            ui::scrollable(
                SharedString::from(format!("page:home:{id}")),
                div()
                    .flex()
                    .flex_row()
                    .gap(px(4.))
                    .pb(px(14.))
                    .children(cards),
            )
            .horizontal()
            .w_full()
            .h(px(card_height() + 14.)),
        )
        .into_any_element()
}

/// A trending title's genres, as the line under its name.
pub fn trend_note(app: &App, kind: Kind, title: &str) -> String {
    app.cover(kind, title)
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
