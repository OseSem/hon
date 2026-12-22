//! Discover: what's trending, and the results of a search across the sources.

use gpui::{AnyElement, ParentElement, Styled, div, px};
use hon_core::model::Kind;
use hon_core::search::TitleGroup;

use super::common::{column, cover_grid, fill, heading, place_mid, row, scroll_page};
use super::home::trend_note;
use super::library::{Art, cover_card};
use crate::theme::{self, colors};
use crate::ui;
use crate::{App, Message, send};

pub fn discover(app: &App) -> AnyElement {
    let c = colors();
    let searched = app.searching || app.outcome.is_some();
    if !searched {
        let col = column(18.).child(
            column(4.)
                .child(ui::text("Discover", 38., theme::BLACK))
                .child(
                    ui::text(
                        "What people are reading this week. Pick one to find it on your sources.",
                        14.,
                        theme::BODY,
                    )
                    .text_color(c.muted),
                ),
        );
        if app.trending.is_empty() && app.trending_novels.is_empty() {
            let hint = if app.prefs.covers {
                "Search for a title above to find it on your sources."
            } else {
                "Trending needs AniList, which is off in Settings. Search above still works."
            };
            return scroll_page(
                "page:discover",
                col.child(ui::text(hint, 14., theme::BODY).text_color(c.faint)),
            );
        }
        let mut body = column(44.);
        for (kind, id, label, trends) in [
            (Kind::Manga, "trend", "Manga", &app.trending),
            (
                Kind::Novel,
                "trend-novel",
                "Light novels",
                &app.trending_novels,
            ),
        ] {
            if trends.is_empty() {
                continue;
            }
            let cards = trends.iter().enumerate().map(|(i, t)| {
                cover_card(
                    (id, i),
                    (kind, &t.title),
                    &trend_note(app, kind, &t.title),
                    None,
                    None,
                    &Art::of(app, kind, &t.title),
                    send(Message::SearchFor(t.title.clone())),
                )
            });
            body = body.child(
                column(14.)
                    .child(heading(None, label))
                    .child(cover_grid(app, cards.collect())),
            );
        }
        return scroll_page("page:discover", col.child(div().h(px(6.))).child(body));
    }
    let query = app.query.trim();
    let title = if app.searching {
        format!("Searching for \u{201c}{query}\u{201d}")
    } else {
        format!("Results for \u{201c}{query}\u{201d}")
    };
    let clear = ui::button(
        "clear-search",
        theme::tab(false),
        Some(send(Message::ClearSearch)),
    )
    .px(px(14.))
    .py(px(7.))
    .child(ui::text("Clear", 13., theme::SEMI));
    let mut col = column(18.).child(
        row(0.)
            .child(fill().child(ui::text(title, 34., theme::BLACK)))
            .child(clear),
    );
    let Some(outcome) = &app.outcome else {
        return scroll_page(
            "page:discover",
            col.child(ui::text("Asking your sources", 14., theme::BODY).text_color(c.muted)),
        );
    };
    for (source, error) in &outcome.failures {
        col = col.child(
            ui::text(
                format!("{} didn't answer: {error}", source.name()),
                12.,
                theme::BODY,
            )
            .text_color(c.faint),
        );
    }
    if outcome.groups.is_empty() {
        if !app.searching {
            col = col.child(
                ui::text(
                    "No source has a title like that. Try another spelling, or fewer words.",
                    15.,
                    theme::BODY,
                )
                .text_color(c.muted),
            );
        }
        return scroll_page("page:discover", col);
    }
    let cards = outcome
        .groups
        .iter()
        .enumerate()
        .map(|(i, g)| result_card(app, g, i))
        .collect();
    scroll_page("page:discover", col.child(cover_grid(app, cards)))
}

fn result_card(app: &App, g: &TitleGroup, i: usize) -> AnyElement {
    let names: Vec<&str> = g.sources.iter().map(|s| s.manga.source.name()).collect();
    let chapters = match g.sources.first().and_then(|s| s.latest) {
        Some(latest) => format!("Up to {} on {}", place_mid(latest), names.join(", ")),
        None => format!("No chapters on {}", names.join(", ")),
    };
    cover_card(
        ("result", i),
        (g.kind, &g.title),
        &chapters,
        None,
        None,
        &Art::of(app, g.kind, &g.title),
        send(Message::OpenResult(i)),
    )
}
