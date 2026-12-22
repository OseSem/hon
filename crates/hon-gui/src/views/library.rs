//! The library: saved series, reading, local folders; as a grid of covers or a list.
//!
//! The header (title, search, shelves, sort and view) stays put; the covers or rows under
//! it are a virtual list (`ui::rows`, a row of cards per list row) inside a cached entity,
//! [`Body`]. The body draws only from [`BodyProps`], the few values it shows, so it can be
//! drawn again without the app. [`Slot`] keeps the body in the page's element state and
//! makes a new one when the props change: a message that changes nothing it shows leaves
//! it cached, and nothing has to notify it from outside.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Div, Entity, IntoElement, ParentElement, Render, RenderOnce,
    SharedString, Stateful, StyleRefinement, Styled, Window, div, px,
};

use hon_core::model::Kind;

use super::common::{
    self, card_height, column, content_width, entry_progress, entry_status, fill, meter, relative,
    row, scroll_page, seg_icon, seg_text, segmented,
};
use super::{CARD_W, CONTENT_MAX, COVER_RATIO};
use crate::settings::{Shows, Sort, View};
use crate::theme::{self, Color, Palette, alpha, colors, icon};
use crate::ui::{self, Picture};
use crate::{App, Item, Message, Pref, Screen, Shelf, send, send_with};

/// How many times the body has been drawn, for checking that caching holds.
pub static BODY_RENDERS: AtomicUsize = AtomicUsize::new(0);

/// A list row: a 46-point cover at the cover ratio and 8 points above and below.
pub const ROW_H: f32 = 46.0 * COVER_RATIO + 16.0;
/// The gap between list rows.
pub const ROW_GAP: f32 = 2.0;
const GRID_GAP: f32 = 4.0;

/// A series' cover as a list or card draws it: its picture, else its initial on its color.
#[derive(Debug, Clone, PartialEq)]
pub struct Art {
    image: Option<Picture>,
    color: Option<Color>,
}

impl Art {
    pub fn of(app: &App, kind: Kind, title: &str) -> Art {
        let cover = app.cover(kind, title);
        Art {
            image: cover.and_then(|c| c.image.clone()),
            color: cover.and_then(|c| c.color),
        }
    }

    /// As `common::cover`, from the art alone. Size it as a div.
    pub fn cover(&self, title: &str, initial: f32, radius: f32) -> Div {
        let frame = div()
            .relative()
            .overflow_hidden()
            .rounded(px(radius))
            .flex_none();
        if let Some(image) = &self.image {
            return frame.child(common::art(image, radius));
        }
        let letter: String = title
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default();
        theme::fill(theme::deep(self.color), radius)
            .on(frame)
            .flex()
            .items_center()
            .justify_center()
            .child(ui::text(letter, initial, theme::BLACK).text_color(alpha(colors().text, 0.35)))
    }

    /// The cover in a list row: 46 points wide.
    pub fn thumb(&self, title: &str) -> Div {
        self.cover(title, 16., 5.)
            .w(px(46.))
            .h(px(46. * COVER_RATIO))
    }

    pub fn vivid(&self) -> Color {
        theme::vivid(self.color)
    }
}

/// What opening a series on a shelf sends.
#[derive(Debug, Clone, PartialEq)]
enum Open {
    Entry(i64),
    Local(PathBuf),
}

impl Open {
    fn message(&self) -> Message {
        match self {
            Open::Entry(id) => Message::OpenEntry {
                id: *id,
                read: false,
            },
            Open::Local(path) => Message::OpenLocal(path.clone()),
        }
    }
}

/// What a list row shows right of the title.
#[derive(Debug, Clone, PartialEq)]
enum Extra {
    /// A series with progress: its chapter's meter, a count, and when it was read.
    Read {
        meter: Option<(u32, u32)>,
        count: String,
        when: String,
    },
    Nothing,
    /// A series on disk never opened: its folder.
    Folder(String),
}

/// A series on a shelf, as its card and its list row draw it.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    kind: Kind,
    title: String,
    open: Open,
    art: Art,
    /// The line under the title.
    note: String,
    progress: Option<(u32, u32)>,
    unread: Option<u32>,
    extra: Extra,
}

impl Shown {
    fn of(app: &App, item: &Item<'_>) -> Shown {
        match item {
            Item::Entry(e) => {
                let id = e.series.id;
                let count = match app.unread.get(&id) {
                    Some(&n) if n > 0 => format!("{n} unread"),
                    _ => format!("{} read", e.read),
                };
                Shown {
                    kind: e.series.kind(),
                    title: e.series.title.clone(),
                    open: Open::Entry(id),
                    art: Art::of(app, e.series.kind(), &e.series.title),
                    note: entry_status(e),
                    progress: entry_progress(e),
                    unread: app.unread.get(&id).copied(),
                    extra: Extra::Read {
                        meter: entry_progress(e),
                        count,
                        when: relative(e.progress.updated_at),
                    },
                }
            }
            Item::Saved(s) => Shown {
                kind: s.kind(),
                title: s.title.clone(),
                open: Open::Entry(s.id),
                art: Art::of(app, s.kind(), &s.title),
                note: "Not started".into(),
                progress: None,
                unread: app.unread.get(&s.id).copied(),
                extra: Extra::Nothing,
            },
            Item::Local(l) => Shown {
                kind: l.series.kind(),
                title: l.series.title().to_string(),
                open: Open::Local(l.series.path().to_path_buf()),
                art: Art::of(app, l.series.kind(), l.series.title()),
                note: l.series.size(),
                progress: None,
                unread: l.id.and_then(|id| app.unread.get(&id).copied()),
                extra: Extra::Folder(hon::config::collapse_home(l.series.folder())),
            },
        }
    }
}

pub fn library(app: &App, shelf: Shelf) -> AnyElement {
    let (items, counts) = shelves(app, shelf);
    let head = header(app, shelf, counts);
    if items.is_empty() {
        let empty = match shelf {
            _ if !app.library_search().trim().is_empty() => "Nothing here matches the search.",
            Shelf::All => "Add a series with Add to library on its page to keep it here.",
            Shelf::Reading => "Nothing half read. Every chapter you opened, you finished.",
            Shelf::Local => {
                "Add a folder of comics or EPUBs in Settings. Downloaded chapters show up here too."
            }
        };
        return scroll_page(
            "page:library-empty",
            column(18.).child(head).child(div().h(px(4.))).child(
                div()
                    .py(px(40.))
                    .child(ui::text(empty, 15., theme::BODY).text_color(colors().muted)),
            ),
        );
    }
    let props = BodyProps {
        shelf,
        list: app.prefs.view == View::List,
        width: content_width(app),
        items,
        palette: colors(),
        glass: theme::glass(),
        cover_colors: theme::cover_colors(),
    };
    // Under iced the toolbar and the body were 18 + 4 + 18 points apart.
    let top = div().w_full().flex().justify_center().flex_none().child(
        div()
            .w_full()
            .max_w(px(CONTENT_MAX))
            .pt(px(12.))
            .px(px(36.))
            .pb(px(40.))
            .child(head),
    );
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(top)
        .child(div().flex_1().min_h_0().w_full().child(Slot { props }))
        .into_any_element()
}

/// What the library shows of the app, worked out again only when the app changed.
type Shelves = (Rc<[Shown]>, [usize; 3]);

thread_local! {
    static SHELVES: std::cell::RefCell<Option<(u64, Shelf, Shelves)>> =
        const { std::cell::RefCell::new(None) };
}

/// The series on `shelf`, and how many each shelf has. Root draws every frame (a wheel
/// turn over the covers is one), and sorting and matching every series each time adds
/// up; between messages nothing here changes.
fn shelves(app: &App, shelf: Shelf) -> Shelves {
    let revision = crate::root::revision();
    let kept = SHELVES.with_borrow(|k| {
        k.as_ref()
            .filter(|(r, s, _)| *r == revision && *s == shelf)
            .map(|(_, _, shown)| shown.clone())
    });
    if let Some(shown) = kept {
        return shown;
    }
    let items: Rc<[Shown]> = app
        .shelf(shelf)
        .iter()
        .map(|item| Shown::of(app, item))
        .collect();
    let count = |s: Shelf| {
        if s == shelf {
            items.len()
        } else {
            app.shelf(s).len()
        }
    };
    let counts = [
        count(Shelf::All),
        count(Shelf::Reading),
        count(Shelf::Local),
    ];
    let shown = (items, counts);
    SHELVES.set(Some((revision, shelf, shown.clone())));
    shown
}

/// The title and search, then the shelves, sort and view; `counts` are the shelves' sizes.
fn header(app: &App, shelf: Shelf, counts: [usize; 3]) -> Div {
    let tab = |label: &'static str, to: Shelf| {
        let n = match to {
            Shelf::All => counts[0],
            Shelf::Reading => counts[1],
            Shelf::Local => counts[2],
        };
        ui::button(
            SharedString::from(format!("shelf-{label}")),
            theme::tab(shelf == to),
            Some(send(Message::Nav(Screen::Library(to)))),
        )
        .px(px(16.))
        .py(px(8.))
        .child(ui::text(format!("{label}  {n}"), 13., theme::SEMI).whitespace_nowrap())
    };
    let sort = app.prefs.sort;
    let view = app.prefs.view;
    let sort_by = |id: &'static str, label: &'static str, to: Sort| {
        seg_text(id, label, sort == to, Message::Pref(Pref::Sort(to)))
    };
    let sorts = segmented(vec![
        sort_by("sort-recent", "Recent", Sort::Recent),
        sort_by("sort-title", "A to Z", Sort::Title),
        sort_by("sort-progress", "Most read", Sort::Progress),
    ]);
    let views = segmented(vec![
        seg_icon(
            "view-covers",
            icon::GRID,
            view == View::Covers,
            Message::Pref(Pref::View(View::Covers)),
        ),
        seg_icon(
            "view-list",
            icon::LIST,
            view == View::List,
            Message::Pref(Pref::View(View::List)),
        ),
    ]);
    let shows = app.prefs.shows;
    let show = |id: &'static str, label: &'static str, to: Shows| {
        seg_text(id, label, shows == to, Message::Pref(Pref::Shows(to)))
    };
    // Nothing to choose between until there's a novel.
    let kinds = (app.reads_novels() || shows != Shows::All).then(|| {
        segmented(vec![
            show("shows-all", "All", Shows::All),
            show("shows-manga", "Manga", Shows::Manga),
            show("shows-novels", "Novels", Shows::Novels),
        ])
    });
    let toolbar = row(8.)
        .flex_wrap()
        .children(kinds)
        .child(tab("Everything", Shelf::All))
        .child(tab("Reading", Shelf::Reading))
        .child(tab("On disk", Shelf::Local))
        .child(fill())
        .map(|bar| {
            if shelf == Shelf::Local {
                bar.child(ui::tip(
                    ui::button(
                        "rescan",
                        theme::round_icon(false),
                        Some(send(Message::Rescan)),
                    )
                    .px(px(10.))
                    .py(px(7.))
                    .child(ui::icon(icon::REFRESH, 15.)),
                    "Read the folders again",
                ))
            } else {
                bar.child(sorts)
            }
        })
        .child(views);
    column(18.)
        .child(
            row(0.)
                .child(ui::text("Library", 38., theme::BLACK).flex_1().min_w_0())
                .child(search(app.library_search())),
        )
        .child(toolbar)
}

/// The library's search field, with a × to empty it, as the top bar's.
fn search(query: &str) -> Div {
    let input = ui::text_input("library-search", query, "Find in library")
        .on_input(send_with(Message::LibrarySearch))
        .look(theme::search)
        .font(theme::BODY, 14.)
        .w(px(320.))
        .h(px(36.))
        .pl(px(41.))
        .pr(px(40.));
    let clear = (!query.is_empty()).then(|| {
        div()
            .absolute()
            .right(px(8.))
            .top_0()
            .h_full()
            .flex()
            .items_center()
            .child(
                ui::button(
                    "library-search-clear",
                    theme::round_icon(false),
                    Some(send(Message::LibrarySearch(String::new()))),
                )
                .p(px(6.))
                .child(ui::icon(icon::CLOSE, 13.)),
            )
    });
    div()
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
                .child(ui::icon(icon::SEARCH, 15.).text_color(colors().muted)),
        )
        .children(clear)
}

/// Everything the body draws.
#[derive(Debug, Clone, PartialEq)]
pub struct BodyProps {
    shelf: Shelf,
    list: bool,
    /// The content's width, which sets how many covers go in a row.
    width: f32,
    items: Rc<[Shown]>,
    palette: Palette,
    glass: bool,
    cover_colors: bool,
}

/// The covers or rows of a shelf: a cached entity.
pub struct Body {
    props: BodyProps,
    /// Keeps the covers on screen while gpui reuses the body's last paint.
    held: ui::image::Held,
}

/// The body in the page's element state, made again when its props change.
#[derive(IntoElement)]
struct Slot {
    props: BodyProps,
}

#[derive(Default)]
struct Kept(Option<Entity<Body>>);

impl RenderOnce for Slot {
    fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let kept = window.use_keyed_state("library-body", cx, |_, _| Kept::default());
        let current = kept
            .read(cx)
            .0
            .clone()
            .filter(|body| body.read(cx).props == self.props);
        let body = current.unwrap_or_else(|| {
            let body = cx.new(|cx| Body {
                props: self.props,
                held: ui::image::Held::new(cx.entity_id()),
            });
            kept.update(cx, |k, _| k.0 = Some(body.clone()));
            body
        });
        body.cached(StyleRefinement::default().size_full())
    }
}

impl Render for Body {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        BODY_RENDERS.fetch_add(1, Ordering::Relaxed);
        self.held.redraw();
        let p = &self.props;
        let items = p.items.clone();
        let width = p.width;
        if p.list {
            return ui::rows("page:library", items.len(), move |i, _, _| {
                centered(width, ROW_H + ROW_GAP, list_row(&items[i], i).h(px(ROW_H)))
                    .into_any_element()
            })
            .size_full();
        }
        // As common::fluid_grid: cells at most a card wide, as many as fit.
        let max_cell = CARD_W + 16.0;
        let per_row = (((width + GRID_GAP) / (max_cell + GRID_GAP)).ceil() as usize).max(1);
        let cell_w = (width - GRID_GAP * (per_row - 1) as f32) / per_row as f32;
        let cell_h = cell_w * card_height() / max_cell;
        let lines = items.len().div_ceil(per_row);
        ui::rows("page:library", lines, move |line, _, _| {
            let start = line * per_row;
            let end = (start + per_row).min(items.len());
            let cells = (start..end).map(|i| {
                div()
                    .w(px(cell_w))
                    .h(px(cell_h))
                    .flex_none()
                    .child(card(&items[i], i))
            });
            let cells = div().flex().flex_row().gap(px(GRID_GAP)).children(cells);
            centered(width, cell_h + GRID_GAP, cells).into_any_element()
        })
        .size_full()
    }
}

/// A list line `h` tall holding `content`, `width` wide, in the middle of the page.
fn centered(width: f32, h: f32, content: impl IntoElement) -> Div {
    div()
        .w_full()
        .h(px(h))
        .flex()
        .justify_center()
        .child(div().w(px(width)).flex_none().child(content))
}

fn card(s: &Shown, i: usize) -> AnyElement {
    cover_card(
        ("shelf-card", i),
        (s.kind, &s.title),
        &s.note,
        s.progress,
        s.unread,
        &s.art,
        send(s.open.message()),
    )
}

/// A cover with the series' name and a line about it, and a meter under the cover when a
/// chapter is in progress. It fills the cell it's given.
///
/// As `common::card`, but drawn from `art` instead of the app, and without clipping the
/// cover's shadow: gpui cuts a shadow at an `overflow_hidden` parent, which drew each
/// card's edge as a dark box. The two lines of text are cut to the card on their own.
pub fn cover_card(
    id: impl Into<gpui::ElementId>,
    (kind, title): (Kind, &str),
    note: &str,
    progress: Option<(u32, u32)>,
    unread: Option<u32>,
    art: &Art,
    on: ui::Handler,
) -> AnyElement {
    let picture = theme::shadow(8.)
        .on(div())
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(art.cover(title, 34., 8.).size_full())
        .children(common::on_cover(kind, unread).into_iter().flatten());
    let line = match progress {
        Some((done, total)) => meter(done, total, art.vivid(), 3.).into_any_element(),
        None => div().h(px(3.)).flex_none().into_any_element(),
    };
    let words = column(3.)
        .flex_none()
        .w_full()
        .min_w_0()
        .child(
            ui::text(SharedString::from(title.to_string()), 14., theme::BOLD)
                .whitespace_nowrap()
                .overflow_hidden(),
        )
        .child(
            ui::text(SharedString::from(note.to_string()), 12., theme::BODY)
                .text_color(colors().muted)
                .whitespace_nowrap()
                .overflow_hidden(),
        );
    ui::button(id, theme::card, Some(on))
        .size_full()
        .p(px(8.))
        .flex_col()
        .items_start()
        .gap(px(8.))
        .child(picture)
        .child(line)
        .child(words)
        .into_any_element()
}

/// The title and the line under it, beside the cover, as list rows have them.
pub fn title_lines(title: &str, note: &str) -> Div {
    column(3.)
        .flex_1()
        .min_w_0()
        .child(
            ui::text(SharedString::from(title.to_string()), 16., theme::BOLD)
                .whitespace_nowrap()
                .overflow_hidden(),
        )
        .child(
            ui::text(SharedString::from(note.to_string()), 12., theme::BODY)
                .text_color(colors().muted)
                .whitespace_nowrap()
                .overflow_hidden(),
        )
}

fn list_row(s: &Shown, i: usize) -> Stateful<Div> {
    let c = colors();
    let small = |t: &str, color: Color| {
        ui::text(SharedString::from(t.to_string()), 12., theme::BODY)
            .text_color(color)
            .whitespace_nowrap()
            .flex_none()
    };
    let line = row(18.)
        .w_full()
        .child(s.art.thumb(&s.title))
        .child(title_lines(&s.title, &s.note))
        .map(|line| match &s.extra {
            Extra::Read {
                meter: m,
                count,
                when,
            } => line
                .child(
                    div()
                        .w(px(150.))
                        .flex_none()
                        .when_some(*m, |d, (done, total)| {
                            d.child(meter(done, total, s.art.vivid(), 4.))
                        }),
                )
                .child(small(count, c.muted).w(px(80.)).overflow_hidden())
                .child(small(when, c.faint).w(px(110.)).overflow_hidden()),
            Extra::Nothing => line,
            Extra::Folder(path) => line.child(small(path, c.faint)),
        });
    ui::button(("shelf-row", i), theme::row, Some(send(s.open.message())))
        .w_full()
        .px(px(12.))
        .py(px(8.))
        .overflow_hidden()
        .child(line)
}

#[cfg(test)]
mod tests {
    use crate::settings::View;
    use crate::snapshots::Harness;
    use crate::{Launch, Message, Pref, Screen, Shelf};

    /// The library as a list, and Discover's trending covers: no shot in the tour has them.
    #[test]
    #[ignore = "needs HON_HOME and HON_SNAPSHOTS"]
    fn list_and_discover() {
        let out = std::path::PathBuf::from(std::env::var_os("HON_SNAPSHOTS").unwrap());
        std::fs::create_dir_all(&out).unwrap();
        let mut h = Harness::boot(&out, Launch::default());
        h.send(Message::Nav(Screen::Library(Shelf::All)));
        h.send(Message::Pref(Pref::View(View::List)));
        h.shot("library-list");
        h.send(Message::Pref(Pref::View(View::Covers)));
        h.send(Message::Nav(Screen::Discover));
        h.shot("discover");
    }
}
