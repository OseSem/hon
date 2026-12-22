//! Updates: new chapters of the library's series, by the day they were found.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use gpui::{
    AnyElement, Div, InteractiveElement, IntoElement, ListAlignment, ListOffset, ListState,
    ParentElement, SharedString, Styled, div, list, point, px,
};
use hon_core::model::{ChapterNo, Kind};

use super::common::{
    art, column, cover_color, day_label, day_of, place, relative, row, time_of, tip,
};
use super::downloads::percent;
use super::{CONTENT_MAX, COVER_RATIO};
use crate::downloads::State as DownloadState;
use crate::theme::{self, Color, alpha, colors, icon};
use crate::ui;
use crate::{App, Message, send};

/// A line of the updates page, with what it shows taken from the app.
enum Item {
    Header {
        status: String,
        idle: bool,
    },
    Empty,
    /// A day's name; `first` is the one at the top of the list.
    Day {
        label: String,
        first: bool,
    },
    Chapter(Box<Chapter>),
}

/// A new chapter, the one at `index` in `app.updates`.
struct Chapter {
    index: usize,
    series: i64,
    number: ChapterNo,
    title: SharedString,
    name: String,
    found_at: i64,
    read: bool,
    fetch: Fetch,
    art: Art,
}

enum Fetch {
    Downloaded,
    Running(usize, usize),
    Waiting,
    Offer,
}

/// New chapters of the library's series, by the day they were found.
pub fn updates(app: &App) -> AnyElement {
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
    let mut items = vec![(
        Item::Header {
            status,
            idle: app.checking.is_none(),
        },
        key(0, ()),
    )];
    if app.updates.is_empty() {
        items.push((Item::Empty, key(1, ())));
    }
    let mut day = None;
    for (index, (new, here)) in app.updates.iter().enumerate() {
        let this = day_of(new.found_at);
        if day.as_ref() != Some(&this) {
            let first = day.is_none();
            items.push((
                Item::Day {
                    label: day_label(&this),
                    first,
                },
                key(2, (new.found_at, first)),
            ));
            day = Some(this);
        }
        let mut name = place(new.chapter);
        if let Some(t) = new
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            name = format!("{name} · {t}");
        }
        let fetch = match app.downloads.state(new.series.id, new.chapter) {
            _ if *here => Fetch::Downloaded,
            Some((_, DownloadState::Running(done, total))) => Fetch::Running(done, total),
            Some((_, DownloadState::Waiting)) => Fetch::Waiting,
            _ => Fetch::Offer,
        };
        let line = Chapter {
            index,
            series: new.series.id,
            number: new.chapter,
            title: new.series.title.clone().into(),
            name,
            found_at: new.found_at,
            read: new.read,
            fetch,
            art: Art::of(app, new.series.kind(), &new.series.title),
        };
        items.push((
            Item::Chapter(Box::new(line)),
            key(3, (new.series.id, new.chapter.to_string())),
        ));
    }
    let (items, keys): (Vec<_>, Vec<_>) = items.into_iter().unzip();
    let items = Rc::new(items);
    paged("page:updates", app, keys, move |i| match &items[i] {
        Item::Header { status, idle } => header(status, *idle),
        Item::Empty => div()
            .pt(px(22.))
            .child(
                ui::text(
                    "New chapters of the series in your library show up here.",
                    15.,
                    theme::BODY,
                )
                .text_color(colors().muted),
            )
            .into_any_element(),
        Item::Day { label, first } => div()
            .pt(px(if *first { 22. } else { 18. }))
            .pb(px(6.))
            .pl(px(12.))
            .child(
                ui::text(SharedString::from(label.clone()), 14., theme::BOLD)
                    .text_color(colors().muted),
            )
            .into_any_element(),
        Item::Chapter(line) => chapter(line),
    })
}

fn header(status: &str, idle: bool) -> AnyElement {
    let refresh = ui::button(
        "check-updates",
        theme::secondary,
        idle.then(|| send(Message::CheckUpdates)),
    )
    .px(px(16.))
    .py(px(8.))
    .gap(px(8.))
    .child(ui::icon(icon::REFRESH, 14.))
    .child(ui::text("Check now", 13., theme::SEMI));
    div()
        .flex()
        .flex_row()
        .items_end()
        .child(
            column(4.)
                .flex_1()
                .min_w_0()
                .child(ui::text("Updates", 38., theme::BLACK))
                .child(
                    ui::text(SharedString::from(status.to_string()), 13., theme::BODY)
                        .text_color(colors().muted),
                ),
        )
        .child(refresh)
        .into_any_element()
}

fn chapter(line: &Chapter) -> AnyElement {
    let c = colors();
    let i = line.index;
    let fetch = match line.fetch {
        Fetch::Downloaded => tip(
            div()
                .id(("update-here", i))
                .p(px(10.))
                .child(ui::icon(icon::DOWNLOADED, 16.).text_color(c.faint)),
            "Downloaded",
        )
        .into_any_element(),
        Fetch::Running(done, total) => div()
            .py(px(10.))
            .px(px(4.))
            .child(ui::text(percent(done, total), 11., theme::BOLD).text_color(c.accent))
            .into_any_element(),
        Fetch::Waiting => tip(
            div()
                .id(("update-waiting", i))
                .p(px(10.))
                .child(ui::icon(icon::CLOCK, 16.).text_color(c.muted)),
            "Waiting to download",
        )
        .into_any_element(),
        Fetch::Offer => tip(
            ui::button(
                ("update-download", i),
                theme::round_icon(false),
                Some(send(Message::DownloadNew(i))),
            )
            .p(px(9.))
            .child(ui::icon(icon::DOWNLOAD, 17.).text_color(c.muted)),
            "Download",
        )
        .into_any_element(),
    };
    let open = ui::button(
        ("update-open", i),
        theme::row,
        Some(send(Message::ReadChapter(line.series, line.number))),
    )
    .flex_1()
    .min_w_0()
    .px(px(12.))
    .py(px(8.))
    .gap(px(18.))
    .overflow_hidden()
    .child(line.art.draw(16., 5.).w(px(46.)).h(px(46. * COVER_RATIO)))
    .child(
        column(3.)
            .flex_1()
            .min_w_0()
            .child(
                ui::text(line.title.clone(), 16., theme::BOLD)
                    .text_color(if line.read { c.faint } else { c.text })
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
            )
            .child(
                ui::text(SharedString::from(line.name.clone()), 13., theme::BODY)
                    .text_color(if line.read { c.faint } else { c.muted })
                    .whitespace_nowrap()
                    .overflow_hidden(),
            ),
    )
    .child(
        ui::text(time_of(line.found_at), 12., theme::BODY)
            .text_color(c.faint)
            .flex_none(),
    );
    row(4.)
        .pb(px(2.))
        .child(open)
        .child(
            div()
                .w(px(40.))
                .flex_none()
                .flex()
                .justify_center()
                .child(fetch),
        )
        .into_any_element()
}

/// A series' cover as [`super::common::cover`] draws it, taken from the app so a list line
/// can draw it without the app at hand.
pub(super) struct Art {
    image: Option<ui::Picture>,
    pub(super) color: Option<Color>,
    letter: String,
}

impl Art {
    pub(super) fn of(app: &App, kind: Kind, title: &str) -> Art {
        Art {
            image: app.cover(kind, title).and_then(|c| c.image.clone()),
            color: cover_color(app, kind, title),
            letter: title
                .chars()
                .find(|c| c.is_alphanumeric())
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_default(),
        }
    }

    /// The cover, or its initial on its color while there's none. Size it as a div.
    pub(super) fn draw(&self, initial: f32, radius: f32) -> Div {
        let frame = div()
            .relative()
            .overflow_hidden()
            .rounded(px(radius))
            .flex_none();
        if let Some(image) = &self.image {
            return frame.child(art(image, radius));
        }
        theme::fill(theme::deep(self.color), radius)
            .on(frame)
            .flex()
            .items_center()
            .justify_center()
            .child(
                ui::text(self.letter.clone(), initial, theme::BLACK)
                    .text_color(alpha(colors().text, 0.35)),
            )
    }
}

/// A key for a line of a [`paged`] list: what it is, and which one.
pub(super) fn key(kind: u8, which: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    (kind, which).hash(&mut h);
    h.finish()
}

struct Paged {
    state: ListState,
    keys: Vec<u64>,
    width: f32,
}

thread_local! {
    static PAGED: RefCell<HashMap<&'static str, Paged>> = RefCell::new(HashMap::new());
}

/// A page as long as its lines, kept to a readable width, that builds only the lines on
/// screen. Its lines differ in height, so it's gpui's `list` rather than [`ui::rows`]: the
/// list remembers each line's height, and `keys` (one per line, saying which it is) tell it
/// which lines changed since the last frame, so it measures only those again and keeps its
/// place.
///
/// `line` draws from what it captured rather than reading the app, which the snapshot
/// harness's Root doesn't hand out (`crate::read_app` is `None` there).
///
/// `id` is a `page:` id. The page starts at its top again whenever Root forgets the pages'
/// places, as on a screen change.
pub(super) fn paged(
    id: &'static str,
    app: &App,
    keys: Vec<u64>,
    line: impl Fn(usize) -> AnyElement + 'static,
) -> AnyElement {
    // Root drops `page:` scroll handles when the screen changes; a fresh one has no mark.
    let mark = ui::scroll::handle(id);
    let fresh = mark.offset().x == px(0.);
    if fresh {
        mark.set_offset(point(px(-1.), px(0.)));
    }
    let width = app.window.width;
    let state = PAGED.with_borrow_mut(|pages| {
        let page = pages.entry(id).or_insert_with(|| Paged {
            state: ListState::new(keys.len(), ListAlignment::Top, px(400.)),
            keys: keys.clone(),
            width,
        });
        if fresh {
            page.state.scroll_to(ListOffset::default());
        }
        if page.keys != keys {
            let same_start = page
                .keys
                .iter()
                .zip(&keys)
                .take_while(|(a, b)| a == b)
                .count();
            let room = page.keys.len().min(keys.len()) - same_start;
            let same_end = page
                .keys
                .iter()
                .rev()
                .zip(keys.iter().rev())
                .take(room)
                .take_while(|(a, b)| a == b)
                .count();
            page.state.splice(
                same_start..page.keys.len() - same_end,
                keys.len() - same_start - same_end,
            );
            page.keys = keys;
        }
        if page.width != width {
            page.width = width;
            page.state.remeasure();
        }
        page.state.clone()
    });
    let lines = list(state.clone(), move |i, _, _| {
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(CONTENT_MAX))
                    .px(px(36.))
                    .child(line(i)),
            )
            .into_any_element()
    })
    .size_full()
    .pt(px(12.))
    .pb(px(72.));
    div()
        .relative()
        .size_full()
        .child(lines)
        .child(ui::scroll::Bar::new(format!("{id}-bar"), state))
        .into_any_element()
}
