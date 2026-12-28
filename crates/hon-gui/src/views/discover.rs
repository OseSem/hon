//! Discover: what's trending, the sources' own lists, and the results of a search across
//! the sources.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, Div, IntoElement, ParentElement, SharedString, Styled, div, px};
use hon_core::model::{Kind, Named};
use hon_core::search::TitleGroup;
use hon_core::sources::Source;

use super::CONTENT_MAX;
use super::common::{
    column, content_width, cover_grid, fill, heading, place_mid, row, scroll_page, seg_text,
    segmented, short,
};
use super::home::trend_note;
use super::library::{Art, cover_card, cover_rows, covers_per_row};
use crate::browse::{At, Msg, Shelf, State, browsable};
use crate::theme::{self, colors, icon};
use crate::ui;
use crate::{App, Message, send, send_with};

/// How many rows below the screen covers are fetched for, and a list's end counts as near.
const AHEAD: usize = 2;
/// The lists of a source fit a segmented control up to this many, and this many letters.
const SEGMENTS: usize = 5;
const SEGMENT_LETTERS: usize = 44;

pub fn discover(app: &App) -> AnyElement {
    let c = colors();
    let searched = app.searching || app.outcome.is_some();
    if !searched {
        if let Some((source, at)) = app.browse.shown(&app.sources) {
            return listed(app, &source, &at);
        }
        let about = ui::text(
            "What people are reading this week. Pick one to find it on your sources.",
            14.,
            theme::BODY,
        )
        .text_color(c.muted);
        let title = ui::text("Discover", 38., theme::BLACK);
        let col = match tabs(app, None) {
            Some(tabs) => column(18.).child(title).child(tabs).child(about),
            None => column(18.).child(column(4.).child(title).child(about)),
        };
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

/// What's trending, then each source with lists of its own; `None` when no source has any.
fn tabs(app: &App, shown: Option<&str>) -> Option<Div> {
    let tab = |id: SharedString, label: SharedString, to: Option<String>| {
        ui::button(
            id,
            theme::tab(shown == to.as_deref()),
            Some(send(Message::Browse(Msg::Tab(to)))),
        )
        .px(px(16.))
        .py(px(8.))
        .child(ui::text(label, 13., theme::SEMI).whitespace_nowrap())
    };
    let mut sources = browsable(&app.sources).peekable();
    sources.peek()?;
    let all = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(px(8.))
        .child(tab("browse-trending".into(), "Trending".into(), None))
        .children(sources.map(|s| {
            let id = s.id();
            tab(
                format!("browse-{}", id.slug()).into(),
                short(id.name(), 32),
                Some(id.slug().to_string()),
            )
        }));
    Some(all)
}

/// The control that picks one of a source's lists.
fn lists(source: &dyn Source, shown: &At) -> AnyElement {
    let lists = source.lists();
    let pick = |l: &Named| Message::Browse(Msg::List(l.id.clone()));
    let letters: usize = lists.iter().map(|l| l.name.chars().count()).sum();
    if lists.len() == 1 {
        return ui::text(short(&lists[0].name, 48), 20., theme::HEAVY).into_any_element();
    }
    if lists.len() <= SEGMENTS && letters <= SEGMENT_LETTERS {
        let segments = lists
            .iter()
            .map(|l| {
                let id = SharedString::from(format!("list-{}", l.id));
                seg_text(id, l.name.clone(), l.id == shown.list, pick(l))
            })
            .collect();
        return segmented(segments).into_any_element();
    }
    let messages: Vec<Message> = lists.iter().map(pick).collect();
    ui::dropdown(
        "browse-lists",
        lists.iter().map(|l| short(&l.name, 40)).collect(),
        lists.iter().position(|l| l.id == shown.list),
        "",
        send_with(move |i: usize| messages[i].clone()),
    )
    .into_any_element()
}

/// A list of a source's: the tabs and lists stay put over the covers.
fn listed(app: &App, source: &Arc<dyn Source>, at: &At) -> AnyElement {
    let c = colors();
    let id = source.id();
    let list = source
        .lists()
        .iter()
        .find(|l| l.id == at.list)
        .map_or(SharedString::default(), |l| short(&l.name, 40));
    let shelf = app.browse.shelf(at);
    let reading = shelf.is_none_or(|s| matches!(s.state, State::Loading(_)));
    let again = ui::tip(
        ui::button(
            "browse-again",
            theme::round_icon(false),
            (!reading).then(|| send(Message::Browse(Msg::Reload))),
        )
        .px(px(10.))
        .py(px(7.))
        .child(ui::icon(icon::REFRESH, 15.)),
        "Read this list again",
    );
    let head = column(18.)
        .child(ui::text("Discover", 38., theme::BLACK))
        .children(tabs(app, Some(id.slug())))
        .child(
            row(8.)
                .child(lists(source.as_ref(), at))
                .child(fill())
                .child(again),
        );
    let top = div().w_full().flex().justify_center().flex_none().child(
        div()
            .w_full()
            .max_w(px(CONTENT_MAX))
            .pt(px(12.))
            .px(px(36.))
            .pb(px(18.))
            .child(head),
    );
    let note = |line: String| ui::text(line, 14., theme::BODY).text_color(c.muted);
    let body = match shelf {
        Some(shelf) if !shelf.entries().is_empty() => covers(app, at, shelf),
        Some(Shelf {
            state: State::Failed(error),
            ..
        }) => plain(
            app,
            column(14.)
                .items_start()
                .child(note(format!("Couldn't load {list}: {error}")))
                .child(more_button("Try again")),
        ),
        Some(shelf) if shelf.state == State::Idle => plain(
            app,
            column(14.)
                .items_start()
                .child(note(format!("{} has nothing in {list} now.", id.name())))
                .when(!shelf.listing.done(), |c| c.child(more_button("Load more"))),
        ),
        _ => plain(
            app,
            column(0.).child(note(format!("Asking {} for {list}", id.name()))),
        ),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(top)
        .child(div().flex_1().min_h_0().w_full().child(body))
        .into_any_element()
}

/// `content` where the covers would be.
fn plain(app: &App, content: Div) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(content.w(px(content_width(app))))
        .into_any_element()
}

fn more_button(label: &'static str) -> gpui::Stateful<Div> {
    ui::button(
        "browse-more",
        theme::secondary,
        Some(send(Message::Browse(Msg::More))),
    )
    .px(px(20.))
    .py(px(10.))
    .child(ui::text(label, 14., theme::BOLD))
}

fn covers(app: &App, at: &At, shelf: &Shelf) -> AnyElement {
    let count = shelf.entries().len();
    let width = content_width(app);
    let foot = (!shelf.listing.done()).then(|| foot(&shelf.state));
    let per_row = covers_per_row(width);
    let shown = {
        let at = at.clone();
        send_with(move |rows: std::ops::Range<usize>| {
            let entries = rows.start * per_row..(rows.end + AHEAD) * per_row;
            Message::Browse(Msg::Shown(at.clone(), entries))
        })
    };
    let list = at.clone();
    // Only the cards on screen are made: a list runs to thousands.
    cover_rows(at.rows_id(), width, count, foot, move |i, cx| {
        crate::read_app(cx, |app| listed_card(app, &list, i))
            .flatten()
            .unwrap_or_else(|| div().into_any_element())
    })
    .on_shown(shown)
    .size_full()
    .into_any_element()
}

fn listed_card(app: &App, at: &At, i: usize) -> Option<AnyElement> {
    let entry = app.browse.shelf(at)?.entries().get(i)?;
    let title = &entry.manga.title;
    let kind = app.kind_of_source(&at.source);
    let art = match app.browse.cover(entry) {
        Some(picture) => Art::with(app, kind, title, picture.clone()),
        None => Art::of(app, kind, title),
    };
    Some(cover_card(
        ("listed", i),
        (kind, title),
        &trend_note(app, kind, title),
        None,
        None,
        &art,
        send(Message::Browse(Msg::Open(Box::new(entry.clone())))),
    ))
}

/// What follows a list that goes on: that more is coming, why it isn't, or a button for it.
fn foot(state: &State) -> Box<dyn Fn() -> AnyElement> {
    let state = state.clone();
    Box::new(move || {
        let line = |s: SharedString| ui::text(s, 13., theme::BODY).text_color(colors().muted);
        let foot = column(12.).w_full().items_center().pt(px(28.));
        match &state {
            State::Loading(_) => foot.child(line("Loading more".into())),
            State::Failed(error) => foot
                .child(line(format!("Couldn't load more: {error}").into()))
                .child(more_button("Try again")),
            State::Idle => foot.child(more_button("Load more")),
        }
        .into_any_element()
    })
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
