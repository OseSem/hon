//! Pieces every screen draws with: pages that scroll at a readable width, headings, cover
//! cards and grids, covers, meters, pills, segmented controls, setting rows, the header
//! over a series' artwork, and dates said the way people say them.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Div, InteractiveElement, IntoElement, ObjectFit, ParentElement, SharedString,
    Styled, div, px,
};

use super::{CARD_W, CONTENT_MAX, COVER_RATIO, GLASS_BLEND, HERO_H, SIDEBAR_W, SYNOPSIS};
use crate::categories::Msg;
use crate::covers::Cover;
use crate::theme::{self, Color, Palette, alpha, colors, icon};
use crate::ui::{self, Handler, ValueHandler};
use crate::{App, Message, send};
use hon_core::db::{LibraryEntry, Progress};
use hon_core::model::{ChapterNo, Kind};

/// The width a page's content gets inside the shell: the window less the sidebar, kept
/// to [`CONTENT_MAX`], less the page's margins.
pub fn content_width(app: &App) -> f32 {
    let page = (app.window.width - SIDEBAR_W).min(CONTENT_MAX);
    (page - 72.0).max(0.0)
}

/// Keeps content to a readable width, centered, scrolling. `id` keeps the page's place
/// apart from other pages': `page:<screen>`.
pub fn scroll_page(id: &str, content: impl IntoElement) -> AnyElement {
    ui::scrollable(
        SharedString::from(id.to_string()),
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(padded(content)),
    )
    .size_full()
    .into_any_element()
}

pub fn padded(content: impl IntoElement) -> Div {
    div()
        .w_full()
        .max_w(px(CONTENT_MAX))
        .pt(px(12.))
        .pr(px(36.))
        .pb(px(72.))
        .pl(px(36.))
        .child(content)
}

/// A column with `gap` points between its children.
pub fn column(gap: f32) -> Div {
    div().flex().flex_col().gap(px(gap))
}

/// A row with `gap` points between its children, centered across.
pub fn row(gap: f32) -> Div {
    div().flex().flex_row().items_center().gap(px(gap))
}

/// Takes the room left in a row or column.
pub fn fill() -> Div {
    div().flex_1().min_w_0()
}

pub fn heading(glyph: Option<char>, label: &str) -> Div {
    row(10.)
        .when_some(glyph, |r, g| {
            r.child(ui::icon(g, 19.).text_color(colors().accent))
        })
        .child(ui::text(
            SharedString::from(label.to_string()),
            22.,
            theme::HEAVY,
        ))
}

/// A quiet text button, as "Show all" beside a heading.
pub fn ghost_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    on: Handler,
) -> AnyElement {
    ui::button(id, theme::ghost, Some(on))
        .px(px(12.))
        .py(px(6.))
        .child(ui::text(label, 13., theme::SEMI))
        .into_any_element()
}

/// A hint that shows when the pointer rests on `content`.
pub fn tip(content: gpui::Stateful<Div>, label: &'static str) -> gpui::Stateful<Div> {
    ui::tip(content, label)
}

/// A count on the accent, as the sidebar and covers show unread and new chapters.
pub fn count_badge(n: usize) -> Div {
    theme::fill(colors().accent, 100.)
        .on(div())
        .flex_none()
        .px(px(7.))
        .py(px(2.))
        .child(ui::text(n.to_string(), 11., theme::BOLD).text_color(colors().on_accent))
}

/// A small label in `c`; `solid` fills it.
pub fn pill(label: String, c: Color, solid: bool) -> Div {
    theme::badge(c, solid)
        .on(div())
        .flex_none()
        .px(px(9.))
        .py(px(4.))
        .child(ui::text(label, 12., theme::SEMI).whitespace_nowrap())
}

/// A segmented control out of `segments`.
pub fn segmented(segments: Vec<AnyElement>) -> Div {
    theme::segments()
        .on(div())
        .flex()
        .flex_row()
        .flex_none()
        .gap(px(2.))
        .p(px(3.))
        .children(segments)
}

pub fn seg_text(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    msg: Message,
) -> AnyElement {
    ui::button(id, theme::segment(on), Some(send(msg)))
        .px(px(12.))
        .py(px(6.))
        .child(ui::text(label.into(), 12., theme::SEMI).whitespace_nowrap())
        .into_any_element()
}

pub fn seg_icon(id: impl Into<gpui::ElementId>, glyph: char, on: bool, msg: Message) -> AnyElement {
    ui::button(id, theme::segment(on), Some(send(msg)))
        .px(px(10.))
        .py(px(6.))
        .child(ui::icon(glyph, 15.))
        .into_any_element()
}

/// A setting: its name, and a line of help when there's one, with `control` at the end.
pub fn setting(name: &str, help: impl Into<SharedString>, control: impl IntoElement) -> Div {
    let help = help.into();
    let label = column(3.)
        .flex_1()
        .min_w_0()
        .child(ui::text(
            SharedString::from(name.to_string()),
            15.,
            theme::SEMI,
        ))
        .when(!help.is_empty(), |l| {
            l.child(ui::text(help, 13., theme::BODY).text_color(colors().muted))
        });
    row(24.).py(px(15.)).child(label).child(control)
}

/// Rows in a card, a hairline between each, under an optional heading.
pub fn group(title: Option<&str>, rows: Vec<AnyElement>) -> Div {
    let mut card = theme::fill(colors().surface, 12.)
        .on(div())
        .flex()
        .flex_col()
        .w_full()
        .px(px(20.))
        .py(px(2.));
    for (i, row) in rows.into_iter().enumerate() {
        if i > 0 {
            card = card.child(div().w_full().h(px(1.)).bg(alpha(colors().text, 0.07)));
        }
        card = card.child(row);
    }
    match title {
        Some(title) => column(10.)
            .child(
                div().px(px(4.)).child(
                    ui::text(SharedString::from(title.to_string()), 14., theme::BOLD)
                        .text_color(colors().muted),
                ),
            )
            .child(card),
        None => card,
    }
}

/// An on/off switch, 22 points tall.
pub fn switch(id: impl Into<gpui::ElementId>, on: bool, change: ValueHandler<bool>) -> AnyElement {
    ui::toggle(id, on, 22., Some(change)).into_any_element()
}

/// The height of a cover card: the cover, its meter and two lines under it.
pub fn card_height() -> f32 {
    CARD_W * COVER_RATIO + 78.0
}

/// How a [`fluid_grid`]'s rows are as tall.
pub enum Rows {
    /// As tall as their tallest cell.
    Shrink,
    /// Each cell this wide for each point of height.
    Aspect(f32),
}

/// Cells at most `max_cell` wide, as many to a row as fit `width` (as iced's fluid grid).
pub fn fluid_grid(
    width: f32,
    max_cell: f32,
    spacing: f32,
    rows: Rows,
    cells: Vec<AnyElement>,
) -> Div {
    let per_row = (((width + spacing) / (max_cell + spacing)).ceil() as usize).max(1);
    let cell_w = (width - spacing * (per_row - 1) as f32) / per_row as f32;
    let cell_h = match rows {
        Rows::Shrink => None,
        Rows::Aspect(ratio) => Some(cell_w / ratio),
    };
    let mut grid = column(spacing).w(px(width));
    let mut cells = cells.into_iter().peekable();
    while cells.peek().is_some() {
        let mut line = div().flex().flex_row().gap(px(spacing));
        for cell in cells.by_ref().take(per_row) {
            line = line.child(
                div()
                    .w(px(cell_w))
                    .flex_none()
                    .when_some(cell_h, |d, h| d.h(px(h)))
                    .child(cell),
            );
        }
        grid = grid.child(line);
    }
    grid
}

/// Cover cards in rows, as wide as the page allows.
pub fn cover_grid(app: &App, cards: Vec<AnyElement>) -> Div {
    fluid_grid(
        content_width(app),
        CARD_W + 16.0,
        4.0,
        Rows::Aspect((CARD_W + 16.0) / card_height()),
        cards,
    )
}

pub fn entry_card(app: &App, e: &LibraryEntry) -> AnyElement {
    card(
        app,
        ("entry", e.series.id as u64),
        (e.series.kind(), &e.series.title),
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
pub fn entry_progress(e: &LibraryEntry) -> Option<(u32, u32)> {
    match (e.progress.read, e.progress.last_page, e.progress.page_count) {
        (false, Some(p), Some(n)) => Some((p + 1, n)),
        _ => None,
    }
}

pub fn entry_status(e: &LibraryEntry) -> String {
    match (e.progress.read, e.progress.last_page, e.progress.page_count) {
        (true, ..) => format!("{} read", place(e.chapter)),
        _ => place_in(e.series.kind(), e.chapter, &e.progress),
    }
}

/// "Chapter 98", or "Vol 3, chapter 7" for a novel's.
pub fn place(n: ChapterNo) -> String {
    match n.volume() {
        Some(volume) => format!("Vol {volume}, chapter {}", n.value()),
        None => format!("Chapter {n}"),
    }
}

/// [`place`] inside a sentence: "chapter 98", "vol 3, chapter 7".
pub fn place_mid(n: ChapterNo) -> String {
    let mut place = place(n);
    place[..1].make_ascii_lowercase();
    place
}

/// A chapter and how far into it reading is: "Chapter 98, page 4 of 19", or
/// "Vol 3, chapter 7 · 62%", as a novel has no pages to count.
pub fn place_in(kind: Kind, n: ChapterNo, progress: &Progress) -> String {
    let at = match (kind, progress.last_page, progress.page_count) {
        (Kind::Manga, Some(p), Some(n)) => format!(", page {} of {n}", p + 1),
        (Kind::Novel, Some(_), _) => format!(" · {}%", progress.percent()),
        _ => String::new(),
    };
    place(n) + &at
}

/// The tag on a novel's cover, telling it from the manga of the same name.
pub fn novel_tag() -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .px(px(7.))
        .py(px(3.))
        .rounded(px(5.))
        .bg(alpha(Color::BLACK, 0.72))
        .child(ui::icon(icon::BOOK, 11.).text_color(Palette::DARK.accent))
        .child(ui::text("Novel", 11., theme::BOLD).text_color(Color::WHITE))
}

/// What sits on a cover: the Novel tag, and how many chapters are unread.
pub fn on_cover(kind: Kind, unread: Option<u32>) -> [Option<Div>; 2] {
    let tag = (kind == Kind::Novel).then(|| {
        div()
            .absolute()
            .top_0()
            .left_0()
            .p(px(7.))
            .child(novel_tag())
    });
    let badge = unread.filter(|&n| n > 0).map(|n| {
        div().absolute().top_0().right_0().p(px(7.)).child(tip(
            div().id("unread").child(count_badge(n as usize)),
            "Unread chapters",
        ))
    });
    [tag, badge]
}

/// A cover with the series' name and a line about it, and a meter under the cover when a
/// chapter is in progress. It fills the cell it's given.
pub fn card(
    app: &App,
    id: impl Into<gpui::ElementId>,
    (kind, title): (Kind, &str),
    note: String,
    progress: Option<(u32, u32)>,
    msg: Message,
    unread: Option<u32>,
) -> AnyElement {
    let picture = theme::shadow(8.)
        .on(div())
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(cover(app, kind, title, 34., 8.).size_full())
        .children(on_cover(kind, unread).into_iter().flatten());
    let line = match progress {
        Some((done, total)) => {
            meter(done, total, theme::vivid(cover_color(app, kind, title)), 3.).into_any_element()
        }
        None => div().h(px(3.)).flex_none().into_any_element(),
    };
    let words = column(3.)
        .flex_none()
        .w_full()
        .child(
            ui::text(SharedString::from(title.to_string()), 14., theme::BOLD)
                .whitespace_nowrap()
                .overflow_hidden(),
        )
        .child(
            ui::text(note, 12., theme::BODY)
                .text_color(colors().muted)
                .whitespace_nowrap()
                .overflow_hidden(),
        );
    ui::button(id, theme::card, Some(send(msg)))
        .size_full()
        .p(px(8.))
        .overflow_hidden()
        .flex_col()
        .items_start()
        .gap(px(8.))
        .child(picture)
        .child(line)
        .child(words)
        .into_any_element()
}

/// A series' cover, or its initial on its color while there's none. Size it as a div.
pub fn cover(app: &App, kind: Kind, title: &str, initial: f32, radius: f32) -> Div {
    let frame = div()
        .relative()
        .overflow_hidden()
        .rounded(px(radius))
        .flex_none();
    if let Some(image) = app.cover(kind, title).and_then(|c| c.image.as_ref()) {
        return frame.child(art(image, radius));
    }
    let letter: String = title
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    theme::fill(theme::deep(cover_color(app, kind, title)), radius)
        .on(frame)
        .flex()
        .items_center()
        .justify_center()
        .child(ui::text(letter, initial, theme::BLACK).text_color(alpha(colors().text, 0.35)))
}

/// A picture covering its parent, cut to its rounded corners.
pub fn art(picture: &ui::Picture, radius: f32) -> impl IntoElement {
    ui::picture(picture)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(px(radius))
        .object_fit(ObjectFit::Cover)
}

pub fn cover_color(app: &App, kind: Kind, title: &str) -> Option<Color> {
    app.cover(kind, title).and_then(|c| c.color)
}

/// How far along a chapter or series is, as a line.
pub fn meter(done: u32, total: u32, color: Color, height: f32) -> Div {
    let total = total.max(1);
    let done = done.min(total);
    let bar = |share: u32, c: Color| {
        let mut d = div().h(px(height)).rounded(px(height / 2.)).bg(c);
        d.style().flex_grow = Some(share as f32);
        d.style().flex_shrink = Some(1.);
        d.style().flex_basis = Some(px(0.).into());
        d
    };
    div()
        .flex()
        .flex_row()
        .w_full()
        .flex_none()
        .gap(px(if done > 0 && done < total { 3. } else { 0. }))
        .when(done > 0, |r| r.child(bar(done, color)))
        .when(done < total, |r| {
            r.child(bar(total - done, alpha(colors().text, 0.14)))
        })
}

pub fn source_name(app: &App, slug: &str) -> String {
    app.sources
        .iter()
        .map(|s| s.id())
        .find(|id| id.slug() == slug)
        .map(|id| id.name().to_string())
        .unwrap_or_else(|| slug.into())
}

/// Adds the series to the library, as Mihon's button does, or takes it out when it's in.
pub fn library_button(app: &App, id: i64) -> AnyElement {
    let on = app.in_library(id);
    let look = move |status| {
        if on {
            theme::round_icon(true)(status)
        } else {
            theme::secondary(status)
        }
    };
    let button = ui::button(
        ("library", id as u64),
        look,
        Some(send(Message::ToggleLibrary(id))),
    )
    .px(px(22.))
    .py(px(12.))
    .gap(px(9.))
    .child(ui::icon(icon::LIBRARY, 16.))
    .child(ui::text(
        if on { "In library" } else { "Add to library" },
        15.,
        theme::BOLD,
    ));
    if on {
        tip(button, "Remove from library").into_any_element()
    } else {
        button.into_any_element()
    }
}

/// Shows the categories a library series is in, and asks for others. Nothing for a series
/// that isn't in the library: only its series have categories.
pub fn categories_button(app: &App, id: i64) -> Option<AnyElement> {
    if !app.in_library(id) {
        return None;
    }
    let names = app.categories.names_of(id);
    let (label, hint) = match names.as_slice() {
        [] => ("Categories".to_string(), "Choose its categories".into()),
        [one] => (one.to_string(), format!("In {one}")),
        [first, rest @ ..] => (
            format!("{first} +{}", rest.len()),
            format!("In {}", names.join(", ")),
        ),
    };
    let button = ui::button(
        ("categories", id as u64),
        theme::secondary,
        Some(send(Message::Categories(Msg::File(id)))),
    )
    .max_w(px(240.))
    .px(px(22.))
    .py(px(12.))
    .gap(px(9.))
    .child(ui::icon(icon::TAG, 16.))
    .child(ui::text(label, 15., theme::BOLD).min_w_0().truncate());
    Some(ui::tip(button, hint).into_any_element())
}

/// A header over the series' artwork (its banner, else its cover blurred, else its
/// color), fading into the background below. `content` sits along its bottom.
pub fn backdrop(app: &App, kind: Kind, title: &str, content: impl IntoElement) -> Div {
    let art_of = app.cover(kind, title);
    let layer = || div().absolute().top_0().left_0().size_full();
    let wash = match art_of {
        Some(Cover {
            banner: Some(banner),
            ..
        }) => layer().opacity(0.95).child(art(banner, 0.)),
        Some(Cover {
            backdrop: Some(soft),
            color,
            ..
        }) => layer()
            .child(art(soft, 0.))
            .child(layer().bg(alpha(theme::deep(*color), 0.55))),
        _ => theme::wash(art_of.and_then(|c| c.color)).on(layer()),
    };
    let mut side = layer().flex().flex_row();
    for (share, look) in theme::fade_side() {
        side = side.child(look.on(div().h_full().w(gpui::relative(share))));
    }
    let mut down = layer().flex().flex_col();
    for (share, look) in theme::fade_down() {
        down = down.child(look.on(div().w_full().h(gpui::relative(share))));
    }
    let glass = theme::glass();
    // Artwork can't fade to see-through, so over glass it stops short and a band below
    // takes its solid edge down to the page's tint.
    let art_h = if glass { HERO_H - GLASS_BLEND } else { HERO_H };
    let art = div()
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(art_h))
        .child(wash)
        .child(side)
        .child(down);
    let band = glass.then(|| {
        theme::fade_out()
            .on(div())
            .absolute()
            .left_0()
            .bottom_0()
            .w_full()
            .h(px(GLASS_BLEND))
    });
    let content = layer().flex().justify_center().child(
        div()
            .w_full()
            .h_full()
            .max_w(px(CONTENT_MAX))
            .pt(px(18.))
            .pr(px(36.))
            .pb(px(30.))
            .pl(px(36.))
            .child(content),
    );
    div()
        .relative()
        .w_full()
        .h(px(HERO_H))
        .flex_none()
        .overflow_hidden()
        .child(art)
        .children(band)
        .child(content)
}

/// The local date of a moment, for grouping history by day.
pub fn day_of(unix: i64) -> Option<jiff::civil::Date> {
    let zone = jiff::tz::TimeZone::system();
    Some(
        jiff::Timestamp::from_second(unix)
            .ok()?
            .to_zoned_datetime(zone)
            .date(),
    )
}

/// "Today", "Yesterday", "Monday", then "November 24" and, from another year, its year.
pub fn day_label(day: &Option<jiff::civil::Date>) -> String {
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
pub fn time_of(unix: i64) -> String {
    let zone = jiff::tz::TimeZone::system();
    jiff::Timestamp::from_second(unix)
        .map(|t| t.to_zoned_datetime(zone).strftime("%H:%M").to_string())
        .unwrap_or_default()
}

/// "today", "yesterday", "3 days ago", "2 weeks ago", else the date.
pub fn relative(unix: i64) -> String {
    relative_to(unix, jiff::Timestamp::now().as_second())
}

pub fn relative_to(unix: i64, now: i64) -> String {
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
pub fn is_new(published: Option<jiff::Timestamp>) -> bool {
    let Some(at) = published else { return false };
    jiff::Timestamp::now().as_second() - at.as_second() < 21 * 86_400
}

/// A description cut at a word near `SYNOPSIS` characters, and whether anything was cut.
pub fn synopsis(description: &str) -> (String, bool) {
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

/// `name` cut to `most` characters, for names a source gives where there's one line.
pub fn short(name: &str, most: usize) -> SharedString {
    if name.chars().count() <= most {
        return name.to_string().into();
    }
    let cut: String = name.chars().take(most.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_name_the_volume_and_say_how_far() {
        let no = |s: &str| ChapterNo::parse_key(s).unwrap();
        assert_eq!(place(no("98")), "Chapter 98");
        assert_eq!(place(no("3:7")), "Vol 3, chapter 7");
        assert_eq!(place_mid(no("3:7")), "vol 3, chapter 7");
        let at = Progress {
            read: false,
            last_page: Some(3),
            page_count: Some(19),
            source: None,
            updated_at: 0,
        };
        let manga = place_in(Kind::Manga, no("98"), &at);
        assert_eq!(manga, "Chapter 98, page 4 of 19");
        let novel = place_in(Kind::Novel, no("3:7"), &at);
        assert_eq!(novel, "Vol 3, chapter 7 · 15%");
    }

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
    fn long_names_are_cut_to_fit() {
        assert_eq!(short("Popular", 7), "Popular");
        assert_eq!(short("Popular now", 9), "Popular…");
        assert_eq!(short("人気の作品一覧", 4), "人気の…");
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
