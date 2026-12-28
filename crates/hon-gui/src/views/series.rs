//! A series' page (its header, facts, description and chapters) and the popup asking which
//! AniList entry it is.
//!
//! The page is one cached entity, [`Page`], over a gpui `list`: the header (artwork, cover,
//! title, facts, buttons, description, bookmarks and the chapters' heading) is the list's
//! first item, each chapter an item after it, and the page's bottom margin the last. So the
//! header scrolls away above the chapters as one page, and only the items on screen are
//! built: One Piece has 1,207 chapters.
//!
//! The page keeps a [`Stamp`] of everything it draws. It watches the window's root, which is
//! notified after every batch of messages, and notifies itself only when the stamp changed:
//! scrolling, or a message about something else, leaves its last frame in place.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ListAlignment,
    ListState, ParentElement, Render, RenderOnce, SharedString, StyleRefinement, Styled,
    Subscription, Window, div, list, px, relative,
};
use hon::commands::track::Choice as LinkChoice;
use hon_core::db::{Link, Progress, resume_page};
use hon_core::model::{ChapterNo, ChapterRef, Kind, SourceId};
use hon_core::novels::{self, chapter_name};
use hon_core::text::minutes;

use super::common::{
    backdrop, categories_button, column, cover, heading, is_new, library_button, meter, pill, row,
    seg_text, segmented, synopsis, tip,
};
use super::{Batch, CONTENT_MAX, COVER_RATIO, SourceChoice};
use crate::books::{Facts, thousands, time_left, volume_name};
use crate::downloads::{Msg as DownloadMsg, State as DownloadState};
use crate::root::Root;
use crate::settings::Bookmark;
use crate::theme::{self, Color, Palette, alpha, colors, icon, mix};
use crate::ui::{self, Picture};
use crate::{App, Message, SeriesView, Tab, send, send_with};

/// How many chapter rows have been built, for checking that the list builds only those on
/// screen.
pub static CHAPTER_ROWS: AtomicUsize = AtomicUsize::new(0);
/// How many times the page has been drawn, for checking that it stays cached.
pub static PAGE_RENDERS: AtomicUsize = AtomicUsize::new(0);

/// A chapter row's height without a "New" pill: the list's guess for rows not measured yet.
const ROW_H: f32 = 46.5;
const POSTER_WIDTH: f32 = 150.0;
const PIE: f32 = 17.0;

pub fn series(_app: &App, view: &SeriesView) -> AnyElement {
    SeriesPage {
        series: view.series.id,
    }
    .into_any_element()
}

/// Finds the app from wherever a page is drawn: the window's root, or a test's view.
type Finder = Rc<dyn for<'a> Fn(&'a gpui::App) -> Option<&'a App>>;

/// The open tab, when it shows series `series`.
fn tab_of(app: &App, series: i64) -> Option<&Tab> {
    app.tab().filter(|t| t.series.series.id == series)
}

/// Embeds the cached [`Page`] of the open series: made the first time it's drawn, and kept
/// while it's drawn in every frame.
#[derive(IntoElement)]
struct SeriesPage {
    series: i64,
}

impl RenderOnce for SeriesPage {
    fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let Some(Some(root)) = window.root::<Root>() else {
            return div().into_any_element();
        };
        let weak = root.downgrade();
        let find: Finder = Rc::new(move |cx| Some(&weak.upgrade()?.read(cx).app));
        page_view(&root, find, self.series, window, cx)
    }
}

/// Holds the page as element state, so it lasts as long as it's drawn. It never notifies,
/// so the page scrolling doesn't redraw the root's other parts.
struct Holder(Entity<Page>);

fn page_view<W: 'static>(
    watched: &Entity<W>,
    find: Finder,
    series: i64,
    window: &mut Window,
    cx: &mut gpui::App,
) -> AnyElement {
    let tab = find(cx).and_then(|app| app.tab()).map_or(0, |t| t.id);
    let key = SharedString::from(format!("series-page:{tab}:{series}"));
    let watched = watched.clone();
    let holder = window.use_keyed_state(key, cx, move |_, cx| {
        Holder(cx.new(|cx| Page::new(&watched, find, series, cx)))
    });
    let page = holder.read(cx).0.clone();
    page.cached(StyleRefinement::default().size_full())
        .into_any_element()
}

/// Everything the page draws, so it's drawn again only when one of them changed. Borrowed
/// from the app to compare, owned to keep.
#[derive(Clone, PartialEq)]
struct Stamp<'a> {
    palette: Palette,
    glass: bool,
    cover_colors: bool,
    tab: u64,
    title: Cow<'a, str>,
    art: Option<Art<'a>>,
    chapters: Cow<'a, [ChapterRef]>,
    progress: Cow<'a, HashMap<ChapterNo, Progress>>,
    downloads: Cow<'a, [(ChapterNo, PathBuf)]>,
    /// This series' chapters in the download queue: number, job and state.
    jobs: Vec<(ChapterNo, u64, DownloadState)>,
    bookmarks: Cow<'a, [Bookmark]>,
    sources: Option<Vec<SourceId>>,
    source: Option<Cow<'a, SourceId>>,
    failed: Option<Cow<'a, str>>,
    link: Option<Cow<'a, Link>>,
    linking: bool,
    logged_in: bool,
    in_library: bool,
    categories: Vec<String>,
    more: bool,
    newest_first: bool,
    unread_only: bool,
    facts: Option<Cow<'a, Facts>>,
    folds: Cow<'a, HashMap<String, bool>>,
    /// How far this novel's export is.
    exporting: Option<(usize, usize)>,
}

#[derive(Clone, PartialEq)]
struct Art<'a> {
    image: Option<Picture>,
    banner: Option<Picture>,
    backdrop: Option<Picture>,
    color: Option<Color>,
    info: Cow<'a, crate::covers::Info>,
}

impl<'a> Stamp<'a> {
    fn of(app: &'a App, series: i64) -> Option<Stamp<'a>> {
        let tab = tab_of(app, series)?;
        let view = &tab.series;
        let queue = &app.downloads;
        let ours = |j: &crate::downloads::Job| j.series == series;
        let jobs = queue
            .running
            .iter()
            .filter(|r| ours(&r.job))
            .map(|r| {
                (
                    r.job.chapter.number,
                    r.job.id,
                    DownloadState::Running(r.done, r.total),
                )
            })
            .chain(
                queue
                    .waiting
                    .iter()
                    .filter(|j| ours(j))
                    .map(|j| (j.chapter.number, j.id, DownloadState::Waiting)),
            )
            .chain(
                queue
                    .failed
                    .iter()
                    .filter(|(j, _)| ours(j))
                    .map(|(j, _)| (j.chapter.number, j.id, DownloadState::Failed)),
            )
            .collect();
        let art = app
            .cover(view.series.kind(), &view.series.title)
            .map(|c| Art {
                image: c.image.clone(),
                banner: c.banner.clone(),
                backdrop: c.backdrop.clone(),
                color: c.color,
                info: Cow::Borrowed(&c.info),
            });
        Some(Stamp {
            palette: colors(),
            glass: theme::glass(),
            cover_colors: theme::cover_colors(),
            tab: tab.id,
            title: Cow::Borrowed(&view.series.title),
            art,
            chapters: Cow::Borrowed(view.chapters()),
            progress: Cow::Borrowed(&view.progress),
            downloads: Cow::Borrowed(&view.downloads),
            jobs,
            bookmarks: Cow::Borrowed(app.bookmarks(series)),
            sources: view
                .group
                .as_ref()
                .map(|g| g.sources.iter().map(|s| s.manga.source.clone()).collect()),
            source: view.source.as_ref().map(Cow::Borrowed),
            failed: view.failed.as_deref().map(Cow::Borrowed),
            link: view.link.as_ref().map(Cow::Borrowed),
            linking: view.linking.is_some(),
            logged_in: app.logged_in(),
            in_library: app.in_library(series),
            categories: (app.categories.names_of(series).iter())
                .map(|n| n.to_string())
                .collect(),
            more: tab.more,
            newest_first: app.newest_first(),
            unread_only: app.unread_only,
            facts: app.facts(series).map(Cow::Borrowed),
            folds: Cow::Borrowed(&view.folds),
            exporting: exporting(app, series),
        })
    }

    fn owned(self) -> Stamp<'static> {
        fn own<T: ToOwned + ?Sized>(c: Cow<'_, T>) -> Cow<'static, T> {
            Cow::Owned(c.into_owned())
        }
        Stamp {
            palette: self.palette,
            glass: self.glass,
            cover_colors: self.cover_colors,
            tab: self.tab,
            title: own(self.title),
            art: self.art.map(|a| Art {
                image: a.image,
                banner: a.banner,
                backdrop: a.backdrop,
                color: a.color,
                info: own(a.info),
            }),
            chapters: own(self.chapters),
            progress: own(self.progress),
            downloads: own(self.downloads),
            jobs: self.jobs,
            bookmarks: own(self.bookmarks),
            sources: self.sources,
            source: self.source.map(own),
            failed: self.failed.map(own),
            link: self.link.map(own),
            linking: self.linking,
            logged_in: self.logged_in,
            in_library: self.in_library,
            categories: self.categories,
            more: self.more,
            newest_first: self.newest_first,
            unread_only: self.unread_only,
            facts: self.facts.map(own),
            folds: own(self.folds),
            exporting: self.exporting,
        }
    }

    /// The chapters listed, in the order they're listed, under their volumes when there are
    /// any. `unfolded` says which volumes show theirs.
    fn order(&self, unfolded: impl Fn(&str) -> bool) -> Vec<Row> {
        let read = |i: &usize| {
            self.progress
                .get(&self.chapters[*i].number)
                .is_some_and(|p| p.read)
        };
        let all = 0..self.chapters.len();
        let order: Vec<usize> = if self.newest_first {
            all.rev().collect()
        } else {
            all.collect()
        };
        let listed = order.into_iter().filter(|i| !(self.unread_only && read(i)));
        if self.chapters.iter().all(|c| c.number.volume().is_none()) {
            return listed.map(Row::Chapter).collect();
        }
        let mut rows = Vec::new();
        let mut volume = String::new();
        let mut shown = true;
        for i in listed {
            let name = volume_name(self.chapters[i].number);
            if name != volume {
                shown = unfolded(&name);
                volume = name;
                rows.push(Row::Volume(i));
            }
            if shown {
                rows.push(Row::Chapter(i));
            }
        }
        rows
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    /// The volume chapter `i` is in.
    Volume(usize),
    Chapter(usize),
}

fn exporting(app: &App, series: i64) -> Option<(usize, usize)> {
    let e = app.exporting.as_ref().filter(|e| e.series == series)?;
    Some((e.done, e.total))
}

/// The series page: a list whose first item is the header, then one item per chapter shown,
/// then the bottom margin.
pub struct Page {
    find: Finder,
    series: i64,
    stamp: Option<Stamp<'static>>,
    order: Rc<[Row]>,
    list: ListState,
    /// Keeps the covers and art drawn while gpui reuses the page's last paint.
    held: ui::image::Held,
    _watch: Subscription,
}

impl Page {
    fn new<W: 'static>(
        watched: &Entity<W>,
        find: Finder,
        series: i64,
        cx: &mut Context<Page>,
    ) -> Page {
        let read = find(cx).and_then(|app| {
            let view = &tab_of(app, series)?.series;
            let stamp = Stamp::of(app, series)?;
            let order = stamp.order(|v| view.unfolded(v));
            Some((stamp.owned(), order))
        });
        let (stamp, order) = read.unzip();
        let order: Rc<[Row]> = order.unwrap_or_default().into();
        let list = ListState::new(order.len() + 2, ListAlignment::Top, px(600.))
            .with_uniform_item_height(px(ROW_H));
        Page {
            find,
            series,
            stamp,
            order,
            list,
            held: ui::image::Held::new(cx.entity_id()),
            _watch: cx.observe(watched, |page, _, cx| page.sync(cx)),
        }
    }

    /// Takes in what changed in the app, and draws again if anything the page shows did.
    fn sync(&mut self, cx: &mut Context<Page>) {
        let (fresh, order) = {
            let Some(app) = (self.find)(cx) else {
                return;
            };
            let Some((live, tab)) = Stamp::of(app, self.series).zip(tab_of(app, self.series))
            else {
                return;
            };
            if self.stamp.as_ref() == Some(&live) {
                return;
            }
            let order = live.order(|v| tab.series.unfolded(v));
            (live.owned(), order)
        };
        let order: Rc<[Row]> = order.into();
        let count = order.len() + 2;
        if count == self.list.item_count() {
            self.list.remeasure_items(0..count);
        } else {
            let top = self.list.logical_scroll_top();
            self.list.reset_with_uniform_height(count, px(ROW_H));
            self.list.scroll_to(top);
        }
        self.order = order;
        self.stamp = Some(fresh);
        cx.notify();
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        PAGE_RENDERS.fetch_add(1, Ordering::Relaxed);
        self.held.redraw();
        let find = self.find.clone();
        let series = self.series;
        let order = self.order.clone();
        let items = list(self.list.clone(), move |i, _, cx| {
            find(cx)
                .and_then(|app| Some(item(app, tab_of(app, series)?, &order, i)))
                .unwrap_or_else(|| div().into_any_element())
        })
        .size_full();
        div()
            .id("series-page")
            .relative()
            .size_full()
            .overflow_hidden()
            .child(items)
            .child(ui::scroll::Bar::new("series-bar", self.list.clone()))
    }
}

/// The list's item `i`: the header, a chapter, or the bottom margin.
fn item(app: &App, tab: &Tab, order: &[Row], i: usize) -> AnyElement {
    let view = &tab.series;
    let color = theme::vivid(super::common::cover_color(
        app,
        view.series.kind(),
        &view.series.title,
    ));
    if i == 0 {
        return header(app, tab, color);
    }
    if let Some(&row) = order.get(i - 1) {
        let first = i == 1 || matches!(order[i - 2], Row::Volume(_));
        let last = !matches!(order.get(i), Some(Row::Chapter(_)));
        return band(match row {
            Row::Volume(index) => volume_row(app, view, index),
            Row::Chapter(index) => {
                CHAPTER_ROWS.fetch_add(1, Ordering::Relaxed);
                match view.series.kind() {
                    Kind::Manga => chapter_row(app, view, index, first, color),
                    // Room between a volume's last chapter and the next volume.
                    Kind::Novel => {
                        novel_row(app, view, index, first, color).when(last, |d| d.pb(px(14.)))
                    }
                }
            }
        })
        .into_any_element();
    }
    let all_read = !view.chapters().is_empty() && order.is_empty();
    band(div().pb(px(72.)).when(all_read, |d| {
        d.child(
            div().px(px(12.)).py(px(20.)).child(
                ui::text("You've read every chapter here.", 14., theme::BODY)
                    .text_color(colors().muted),
            ),
        )
    }))
    .into_any_element()
}

/// Content kept to the page's readable width, centered, as `padded` keeps it.
fn band(content: impl IntoElement) -> gpui::Div {
    div().w_full().flex().justify_center().child(
        div()
            .w_full()
            .max_w(px(CONTENT_MAX))
            .px(px(36.))
            .child(content),
    )
}

/// The artwork with the cover, title, facts and buttons on it, then the description,
/// bookmarks and the chapters' heading.
fn header(app: &App, tab: &Tab, color: Color) -> AnyElement {
    let view = &tab.series;
    let (kind, title) = (view.series.kind(), &view.series.title);
    let art = app.cover(kind, title);
    let c = colors();
    let chapters = view.chapters();

    let novel = kind == Kind::Novel;
    let mut facts = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.));
    if novel {
        facts = facts.child(
            theme::badge(c.text, false)
                .on(div())
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .px(px(9.))
                .py(px(4.))
                .child(ui::icon(icon::BOOK, 12.))
                .child(ui::text("Light novel", 12., theme::SEMI)),
        );
    }
    if let Some(info) = art.map(|c| &c.info) {
        if let Some(score) = info.score {
            facts = facts.child(
                theme::badge(c.accent, true)
                    .on(div())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .px(px(9.))
                    .py(px(4.))
                    .child(ui::icon(icon::STAR, 12.))
                    .child(ui::text(format!("{score}%"), 12., theme::BOLD)),
            );
        }
        if let Some(status) = &info.status {
            facts = facts.child(pill(status.clone(), c.text, false));
        }
        if let Some(year) = info.year {
            facts = facts.child(pill(year.to_string(), c.text, false));
        }
        for genre in info.genres.iter().take(4) {
            facts = facts.child(pill(genre.clone(), c.text, false));
        }
    }
    if !view.downloads.is_empty() {
        let count = match view.downloads.len() {
            1 => "1 chapter downloaded".to_string(),
            n => format!("{n} chapters downloaded"),
        };
        facts = facts.child(pill(count, c.text, false));
    }
    let name =
        ui::text(SharedString::from(title.clone()), 48., theme::BLACK).line_height(relative(1.02));
    let mut info = column(14.).w_full().max_w(px(820.));
    info = match novel {
        true => info.child(facts).child(name).children(credits(app, view)),
        false => info.child(name).child(facts),
    };

    let mut actions = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(10.));
    if let Some((i, page)) = view.resume() {
        let ch = &chapters[i];
        let label = match (page, view.progress.get(&ch.number)) {
            (0, Some(p)) if p.read => format!("Read {} again", called(ch)),
            (0, _) if i == 0 && view.progress.is_empty() => "Start reading".to_string(),
            (0, _) => format!("Read {}", called(ch)),
            _ if novel => format!("Continue {}", called(ch)),
            (p, _) => format!("Continue chapter {}, page {}", ch.number, p + 1),
        };
        actions = actions.child(
            ui::button("continue", theme::primary, Some(send(Message::Continue)))
                .px(px(26.))
                .py(px(12.))
                .gap(px(9.))
                .child(ui::icon(icon::PLAY, 15.))
                .child(ui::text(label, 15., theme::BOLD)),
        );
    }
    actions = actions.child(library_button(app, view.series.id));
    actions = actions.children(categories_button(app, view.series.id));
    if let Some(anilist) = anilist_button(app, view) {
        actions = actions.child(anilist);
    }
    let on_disk = view
        .source
        .as_ref()
        .is_none_or(|s| s.slug() == novels::SLUG);
    if view.group.is_some() && !(novel && on_disk) {
        let names = Batch::MENU.iter().map(|b| b.to_string().into()).collect();
        actions = actions.child(
            ui::dropdown(
                "download-many",
                names,
                None,
                "Download",
                send_with(|i: usize| Message::DownloadMany(Batch::MENU[i])),
            )
            .action(true)
            .text_size(15.)
            .width(198.),
        );
    }
    if novel {
        actions = actions.children(export_button(app, view));
    }
    if let (Some(group), Some(source)) = (&view.group, &view.source) {
        let ids: Vec<SourceId> = group
            .sources
            .iter()
            .map(|s| s.manga.source.clone())
            .collect();
        let names = ids.iter().map(|id| match id.slug() {
            novels::SLUG => "On disk".into(),
            _ => id.name().to_string().into(),
        });
        let names = names.collect();
        let selected = ids.iter().position(|id| id == source);
        let picker = ui::dropdown(
            "source",
            names,
            selected,
            "Source",
            send_with(move |i: usize| Message::PickSource(SourceChoice(ids[i].clone()))),
        )
        .text_size(13.);
        // One piece, so a narrow window wraps it whole onto the next line.
        actions = actions.child(
            row(10.)
                .flex_none()
                .child(div().w(px(6.)))
                .child(ui::text("Source", 13., theme::BODY).text_color(c.muted))
                .child(picker),
        );
    } else {
        let note = match &view.failed {
            Some(e) => e.clone(),
            None if view.downloads.is_empty() => "Finding it on your sources".into(),
            None => "Your downloaded chapters are ready. Finding the rest on your sources.".into(),
        };
        info = info.child(ui::text(note, 14., theme::BODY).text_color(c.muted));
    }
    info = info.child(actions);

    let back = tip(
        ui::button("back", theme::secondary, Some(send(Message::Back)))
            .p(px(9.))
            .child(ui::icon(icon::LEFT, 20.)),
        "Back",
    );
    let top = div()
        .size_full()
        .flex()
        .flex_col()
        .justify_between()
        .child(div().flex().child(back))
        .child(
            row(36.)
                .items_end()
                .child(
                    theme::shadow(10.).on(div()).flex_none().child(
                        cover(app, kind, title, 64., 10.)
                            .w(px(196.))
                            .h(px(196. * COVER_RATIO)),
                    ),
                )
                .child(div().flex_1().min_w_0().child(info)),
        );

    let mut body = column(34.).pt(px(12.));
    if let Some(description) = art.and_then(|c| c.info.description.as_deref()) {
        let (short, cut) = synopsis(description);
        let shown = if tab.more {
            description.to_string()
        } else {
            short
        };
        body = body.child(
            column(6.)
                .max_w(px(820.))
                .child(
                    ui::text(shown, 15., theme::BODY)
                        .line_height(relative(1.55))
                        .text_color(mix(c.text, c.muted, 0.45)),
                )
                .when(cut, |about| {
                    about.child(
                        div().flex().child(
                            ui::button("more", theme::ghost, Some(send(Message::More)))
                                .py(px(4.))
                                .child(ui::text(
                                    if tab.more { "Show less" } else { "Show more" },
                                    13.,
                                    theme::BOLD,
                                )),
                        ),
                    )
                }),
        );
    }
    let marks = app.bookmarks(view.series.id);
    if !marks.is_empty() && !chapters.is_empty() {
        let chips = marks.iter().enumerate().map(|(k, mark)| {
            let index = chapters
                .iter()
                .position(|c| c.number.to_string() == mark.chapter);
            ui::button(
                ("bookmark", k),
                theme::tab(false),
                index.map(|i| send(Message::Read(i, mark.page))),
            )
            .px(px(14.))
            .py(px(8.))
            .gap(px(8.))
            .child(ui::icon(icon::BOOKMARKED, 14.).text_color(color))
            .child(ui::text(
                match index {
                    Some(i) if novel => {
                        let chapter = crate::novel::label(&chapters[i]);
                        format!("{chapter}, paragraph {}", mark.page + 1)
                    }
                    _ => format!("Chapter {}, page {}", mark.chapter, mark.page + 1),
                },
                13.,
                theme::SEMI,
            ))
        });
        body = body.child(
            column(14.).child(heading(None, "Bookmarks")).child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(chips),
            ),
        );
    }
    if !chapters.is_empty() {
        body = body.child(chapters_heading(app, view, color)).pb(px(14.));
    }
    div()
        .flex()
        .flex_col()
        .w_full()
        .child(backdrop(app, kind, title, top))
        .child(band(body))
        .into_any_element()
}

/// "Chapters", how many are read, and how they're filtered and sorted.
fn chapters_heading(app: &App, view: &SeriesView, color: Color) -> gpui::Div {
    let read = view.read_count();
    let total = view.chapters().len();
    let order = ui::button("sort", theme::tab(false), Some(send(Message::SortChapters)))
        .px(px(14.))
        .py(px(8.))
        .gap(px(7.))
        .child(ui::icon(icon::SORT, 14.))
        .child(ui::text(
            if app.newest_first() {
                "Newest first"
            } else {
                "Oldest first"
            },
            12.,
            theme::SEMI,
        ));
    row(10.)
        .w_full()
        .child(
            column(4.)
                .flex_1()
                .min_w_0()
                .child(heading(None, "Chapters"))
                .child(
                    ui::text(
                        format!("{read} of {total} read{}", left(app, view)),
                        13.,
                        theme::BODY,
                    )
                    .text_color(colors().muted),
                ),
        )
        // A novel's volumes each say how much of them is read.
        .when(view.series.kind() == Kind::Manga, |r| {
            r.child(div().w(px(180.)).flex_none().child(meter(
                read as u32,
                total as u32,
                color,
                5.,
            )))
            .child(div().w(px(14.)).flex_none())
        })
        .child(segmented(vec![
            seg_text("all", "All", !app.unread_only, Message::UnreadOnly(false)),
            seg_text(
                "unread",
                "Unread",
                app.unread_only,
                Message::UnreadOnly(true),
            ),
        ]))
        .child(order)
}

/// " · about 8 hours left" for a novel whose chapters left to read were all counted.
fn left(app: &App, view: &SeriesView) -> String {
    let percent = |n: &ChapterNo| view.progress.get(n).map_or(0, Progress::percent);
    let chapters = view
        .chapters()
        .iter()
        .map(|c| (c.number, percent(&c.number)));
    match app
        .facts(view.series.id)
        .and_then(|f| f.words_left(chapters))
    {
        Some(words) if words > 0 => format!(" · {}", time_left(words)),
        _ => String::new(),
    }
}

/// Who wrote the novel, and who drew for it.
fn credits(app: &App, view: &SeriesView) -> Option<gpui::Div> {
    let info = app.cover(Kind::Novel, &view.series.title).map(|c| &c.info);
    let author = info.and_then(|i| i.author.clone()).or_else(|| {
        let authors = &app.facts(view.series.id)?.authors;
        (!authors.is_empty()).then(|| authors.join(", "))
    })?;
    let c = colors();
    let artist = info
        .and_then(|i| i.illustrator.as_ref())
        .filter(|name| **name != author)
        .map(|name| {
            ui::text(format!("· illustrated by {name}"), 14., theme::BODY).text_color(c.muted)
        });
    Some(
        row(5.)
            .flex_wrap()
            .child(ui::text(author, 14., theme::SEMI).text_color(mix(c.text, c.muted, 0.3)))
            .children(artist),
    )
}

/// The chapter inside a button's label: "chapter 7". In a book only its title says which
/// one it is: "“Prologue”".
fn called(ch: &ChapterRef) -> String {
    let in_book = ch.source.slug() == novels::SLUG || ch.number.volume().is_some();
    if !in_book {
        return format!("chapter {}", ch.number);
    }
    let name = chapter_name(ch.number, ch.title.as_deref(), ch.source.slug());
    if name
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("chapter "))
    {
        let short = name.split(':').next().unwrap_or(&name);
        return format!("chapter {}", &short[8..]);
    }
    match name.char_indices().nth(32) {
        Some((cut, _)) => format!("“{}…”", name[..cut].trim_end()),
        None => format!("“{name}”"),
    }
}

/// Writes the novel as one EPUB, or says how far that is. Not for one that's on disk as
/// whole books.
fn export_button(app: &App, view: &SeriesView) -> Option<AnyElement> {
    let look = |id: &'static str, glyph: char, label: String, msg: Message| {
        ui::button(id, theme::secondary, Some(send(msg)))
            .px(px(22.))
            .py(px(12.))
            .gap(px(9.))
            .child(ui::icon(glyph, 15.))
            .child(ui::text(label, 15., theme::BOLD))
    };
    if let Some((done, total)) = exporting(app, view.series.id) {
        let label = format!("Exporting {done} of {total}");
        let button = look("export-stop", icon::CLOSE, label, Message::StopExport);
        return Some(tip(button, "Stop").into_any_element());
    }
    let online = view
        .source
        .as_ref()
        .is_some_and(|s| s.slug() != novels::SLUG);
    let some = !view.downloads.is_empty() || in_parts(view.chapters());
    if app.exporting.is_some() || !(online || some) {
        return None;
    }
    if !online || view.downloads.is_empty() {
        let label = "Export as EPUB".to_string();
        let button = look("export", icon::EXPORT, label, Message::Export(Batch::All));
        return Some(button.into_any_element());
    }
    const WHICH: [Batch; 2] = [Batch::Downloaded, Batch::All];
    Some(
        ui::dropdown(
            "export-which",
            WHICH.iter().map(|b| b.to_string().into()).collect(),
            None,
            "Export as EPUB",
            send_with(|i: usize| Message::Export(WHICH[i])),
        )
        .action(true)
        .text_size(15.)
        .width(210.)
        .into_any_element(),
    )
}

/// Whether chapters are in files of their own, as hon downloads them. A book that isn't a
/// numbered volume has all its chapters in one file.
fn in_parts(chapters: &[ChapterRef]) -> bool {
    let loose = chapters.iter().filter(|c| c.number.volume().is_none());
    let mut files = loose.filter_map(novels::chapter_file);
    let first = files.next();
    files.any(|f| Some(&f) != first.as_ref())
}

/// The volume chapter `i` is in: its cover, and how much of it is read. Folds its chapters.
fn volume_row(app: &App, view: &SeriesView, i: usize) -> gpui::Div {
    let c = colors();
    let Some(ch) = view.chapters().get(i) else {
        return div();
    };
    let name = volume_name(ch.number);
    let volume = ch.number.volume();
    let inside = || {
        view.chapters()
            .iter()
            .filter(|c| c.number.volume() == volume)
    };
    let read = |c: &&ChapterRef| view.progress.get(&c.number).is_some_and(|p| p.read);
    let count = format!(
        "{} of {} read",
        inside().filter(read).count(),
        inside().count()
    );
    let shown = view.unfolded(&name);
    let picture = app
        .facts(view.series.id)
        .and_then(|f| f.covers.get(&name))
        .map(|p| ui::picture(p).size_full());
    let look = |status: ui::Status| {
        let c = colors();
        let lift = match status {
            ui::Status::Hovered | ui::Status::Pressed => 0.05,
            _ => 0.0,
        };
        ui::Look::fill(mix(c.surface, c.text, lift), 8.0).text(c.text)
    };
    div().w_full().pb(px(4.)).child(
        ui::button(
            ("volume", i),
            look,
            Some(send(Message::FoldVolume(name.clone()))),
        )
        .w_full()
        .h(px(54.))
        .px(px(15.))
        .gap(px(14.))
        .child(
            div()
                .w(px(17.))
                .flex_none()
                .child(ui::icon(if shown { icon::DOWN } else { icon::RIGHT }, 17.)),
        )
        .when(volume.is_some(), |r| {
            r.child(
                div()
                    .w(px(27.))
                    .h(px(39.))
                    .flex_none()
                    .rounded(px(3.))
                    .overflow_hidden()
                    .bg(alpha(c.text, 0.08))
                    .children(picture),
            )
        })
        .child(ui::text(name, 15., theme::BOLD).flex_1().min_w_0())
        .child(ui::text(count, 13., theme::BODY).text_color(c.muted)),
    )
}

/// How much of a chapter is read, as a pie.
fn pie(share: f32, ink: Color) -> gpui::Div {
    let turn = share.clamp(0.04, 0.96) * std::f32::consts::TAU;
    div()
        .size(px(PIE))
        .rounded(px(PIE / 2.0))
        .bg(alpha(colors().text, 0.22))
        .child(
            gpui::canvas(
                |_, _, _| {},
                move |b, (), window, _| {
                    let r = b.size.width / 2.0;
                    let to =
                        |angle: f32| b.center() + gpui::point(r * angle.sin(), -r * angle.cos());
                    let mut path = gpui::PathBuilder::fill();
                    path.move_to(b.center());
                    path.line_to(to(0.0));
                    path.arc_to(
                        gpui::point(r, r),
                        px(0.),
                        turn > std::f32::consts::PI,
                        true,
                        to(turn),
                    );
                    path.close();
                    if let Ok(path) = path.build() {
                        window.paint_path(path, ink);
                    }
                },
            )
            .size_full(),
        )
}

/// A novel's chapter `i`: how much of it is read, its name, and how long it is, or when it
/// came out when its text isn't here to count.
fn novel_row(app: &App, view: &SeriesView, i: usize, first: bool, color: Color) -> gpui::Div {
    let c = colors();
    let Some(ch) = view.chapters().get(i) else {
        return div();
    };
    let n = ch.number;
    let progress = view.progress.get(&n);
    let read = progress.is_some_and(|p| p.read);
    let percent = progress.map_or(0, Progress::percent);
    let here = view.downloaded(n);
    let in_book = ch.source.slug() == novels::SLUG;
    let words = app.facts(view.series.id).and_then(|f| f.words.get(&n));
    let side = |text: String, w: f32| {
        ui::text(text, 13., theme::BODY)
            .text_color(c.faint)
            .w(px(w))
            .flex_none()
            .text_right()
            .whitespace_nowrap()
    };
    let name = row(12.)
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .child(
            ui::text(
                chapter_name(n, ch.title.as_deref(), ch.source.slug()),
                15.,
                theme::BOLD,
            )
            .text_color(if read { c.muted } else { c.text })
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap(),
        )
        .when(!read && percent > 0, |r| {
            r.child(
                ui::text(format!("{percent}%"), 13., theme::BOLD)
                    .text_color(color)
                    .flex_none(),
            )
        })
        // A file's date is when it was copied here.
        .when(!read && !in_book && is_new(ch.published), |r| {
            r.child(pill("New".into(), c.accent, true))
        })
        .when(here, |r| {
            r.child(tip(
                div()
                    .id(("here", i))
                    .flex_none()
                    .child(ui::icon(icon::DOWNLOADED, 14.).text_color(c.muted)),
                "Downloaded",
            ))
        });
    let label = row(10.).w_full().child(name);
    let label = match words {
        Some(&words) => label
            .child(side(format!("{} words", thousands(words)), 100.))
            .child(side(format!("{} min", minutes(words)), 70.)),
        None => label.child(side(
            ch.published
                .filter(|_| !in_book)
                .map(|t| t.strftime("%b %-d, %Y").to_string())
                .unwrap_or_default(),
            110.,
        )),
    };
    let open = Message::Read(i, view.page_in(n));
    let open = ui::button(("open", i), theme::row, Some(send(open)))
        .flex_1()
        .min_w_0()
        .px(px(14.))
        .py(px(12.))
        .overflow_hidden()
        .child(label);
    let state = match (read, percent) {
        (true, _) => ui::icon(icon::CIRCLE_CHECK, 18.)
            .text_color(c.muted)
            .into_any_element(),
        (false, 0) => ui::icon(icon::CIRCLE, 18.)
            .text_color(c.faint)
            .into_any_element(),
        (false, p) => pie(p as f32 / 100.0, color).into_any_element(),
    };
    let mark = tip(
        ui::button(
            ("mark", i),
            theme::round_icon(false),
            Some(send(Message::ToggleRead(n))),
        )
        .size(px(36.))
        .justify_center()
        .child(state),
        if read {
            "Mark as unread"
        } else {
            "Mark as read"
        },
    );
    column(0.)
        .w_full()
        .when(!first, |d| {
            d.child(div().w_full().h(px(1.)).bg(alpha(c.text, 0.06)))
        })
        .child(
            row(4.)
                .w_full()
                .pl(px(8.))
                .child(mark)
                .child(open)
                .when(!in_book, |r| {
                    r.child(download_control(app, view, ch, i, here))
                }),
        )
}

/// Chapter `i`: whether it's read, its name, how far into it reading is, when it came out,
/// and its download. A hairline above it, unless it's the first.
fn chapter_row(app: &App, view: &SeriesView, i: usize, first: bool, color: Color) -> gpui::Div {
    let c = colors();
    let Some(ch) = view.chapters().get(i) else {
        return div();
    };
    let source = view.progress_source();
    let progress = view.progress.get(&ch.number);
    let read = progress.is_some_and(|p| p.read);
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
    let ink = if read { c.faint } else { c.text };
    let mut name = row(12.).flex_1().min_w_0().overflow_hidden().child(
        ui::text(format!("Chapter {}", ch.number), 15., theme::BOLD)
            .text_color(ink)
            .flex_none()
            .whitespace_nowrap(),
    );
    if let Some(title) = ch.title.as_deref().filter(|t| !t.trim().is_empty()) {
        name = name.child(
            ui::text(title.trim().to_string(), 14., theme::BODY)
                .text_color(if read { c.faint } else { c.muted })
                .whitespace_nowrap()
                .min_w_0()
                .overflow_hidden(),
        );
    }
    if !read && is_new(ch.published) {
        name = name.child(pill("New".into(), c.accent, true));
    }
    if here {
        name = name.child(tip(
            div()
                .id(("here", i))
                .flex_none()
                .child(ui::icon(icon::DOWNLOADED, 14.).text_color(c.muted)),
            "Downloaded",
        ));
    }
    let mut label = row(16.).w_full().child(name);
    if let Some((page, count)) = in_progress {
        label = label
            .child(
                div()
                    .w(px(90.))
                    .flex_none()
                    .child(meter(page, count, color, 4.)),
            )
            .child(
                ui::text(format!("Page {page} of {count}"), 12., theme::SEMI)
                    .text_color(color)
                    .flex_none()
                    .whitespace_nowrap(),
            );
    }
    label = label.child(
        ui::text(date, 12., theme::BODY)
            .text_color(c.faint)
            .w(px(96.))
            .flex_none()
            .whitespace_nowrap(),
    );
    let page = match (read, here) {
        (true, _) => 0,
        // A downloaded chapter is the same file whichever source it came from.
        (false, true) => progress.and_then(|p| p.last_page).unwrap_or(0),
        (false, false) => resume_page(progress, &source),
    };
    let open = ui::button(("open", i), theme::row, Some(send(Message::Read(i, page))))
        .flex_1()
        .min_w_0()
        .px(px(12.))
        .py(px(13.))
        .overflow_hidden()
        .child(label);
    let mark = tip(
        ui::button(
            ("mark", i),
            theme::round_icon(false),
            Some(send(Message::ToggleRead(ch.number))),
        )
        .p(px(9.))
        .child(
            ui::icon(
                if read {
                    icon::CIRCLE_CHECK
                } else {
                    icon::CIRCLE
                },
                18.,
            )
            .text_color(if read { color } else { c.faint }),
        ),
        if read {
            "Mark as unread"
        } else {
            "Mark as read"
        },
    );
    column(0.)
        .w_full()
        .when(!first, |d| {
            d.child(div().w_full().h(px(1.)).bg(alpha(c.text, 0.06)))
        })
        .child(
            row(4.)
                .w_full()
                .child(mark)
                .child(open)
                .child(download_control(app, view, ch, i, here)),
        )
}

/// A chapter's download button: download, queued, how far, failed, or delete.
fn download_control(
    app: &App,
    view: &SeriesView,
    ch: &ChapterRef,
    i: usize,
    here: bool,
) -> gpui::Div {
    let c = colors();
    let round = |glyph: char, ink: Color, msg: Message| {
        ui::button(("fetch", i), theme::round_icon(false), Some(send(msg)))
            .p(px(9.))
            .child(ui::icon(glyph, 17.).text_color(ink))
    };
    let control = match app.downloads.state(view.series.id, ch.number) {
        _ if here => Some(tip(
            round(icon::TRASH, c.faint, Message::DeleteDownload(ch.number)),
            "Delete download",
        )),
        Some((id, DownloadState::Running(done, total))) => Some(tip(
            ui::button(
                ("fetch", i),
                theme::round_icon(false),
                Some(send(Message::Download(DownloadMsg::Cancel(id)))),
            )
            .px(px(4.))
            .py(px(10.))
            .child(ui::text(percent(done, total), 11., theme::BOLD).text_color(c.accent)),
            "Downloading. Click to stop",
        )),
        Some((id, DownloadState::Waiting)) => Some(tip(
            round(
                icon::CLOCK,
                c.muted,
                Message::Download(DownloadMsg::Cancel(id)),
            ),
            "Waiting to download. Click to cancel",
        )),
        Some((_, DownloadState::Failed)) => Some(tip(
            round(icon::ALERT, c.accent, Message::DownloadChapter(i)),
            "Download failed. Click to try again",
        )),
        None if crate::downloadable(ch) => Some(tip(
            round(icon::DOWNLOAD, c.muted, Message::DownloadChapter(i)),
            "Download",
        )),
        None => None,
    };
    div()
        .w(px(40.))
        .flex_none()
        .flex()
        .justify_center()
        .children(control)
}

fn percent(done: usize, total: usize) -> String {
    format!("{}%", (done * 100).checked_div(total).unwrap_or(0))
}

fn anilist_button(app: &App, view: &SeriesView) -> Option<AnyElement> {
    if !app.logged_in() {
        return None;
    }
    let on = view.link.as_ref().is_some_and(|l| l.remote_id.is_some());
    let open = match &view.linking {
        Some(_) => Message::LinkLater(view.series.id),
        None => Message::ChangeLink(view.series.id),
    };
    let button = ui::button(
        "anilist",
        theme::secondary,
        view.group.is_some().then(|| send(open)),
    )
    .px(px(22.))
    .py(px(12.))
    .gap(px(9.))
    .child(ui::icon(
        if on { icon::CIRCLE_CHECK } else { icon::LINK },
        16.,
    ))
    .child(ui::text("AniList", 15., theme::BOLD));
    let label = match (on, &view.link) {
        (true, _) => "Tracked on AniList",
        (false, Some(_)) => "Not tracked",
        (false, None) => "Pick its AniList entry",
    };
    Some(tip(button, label).into_any_element())
}

/// Asks which AniList entry the series is, over the reader or its page: AniList's matches
/// as posters in a row, picked with a click or ← → and Enter.
pub fn link_popup(
    screen: AnyElement,
    p: &crate::tracking::Picking,
    view: &SeriesView,
) -> AnyElement {
    let c = colors();
    let series = p.series;
    let current = view.link.as_ref().and_then(|l| l.remote_id);
    let close = ui::button(
        "link-close",
        theme::round_icon(false),
        Some(send(Message::LinkLater(series))),
    )
    .p(px(8.))
    .child(ui::icon(icon::CLOSE, 16.));
    let head = div()
        .flex()
        .flex_row()
        .items_start()
        .child(
            column(6.)
                .flex_1()
                .min_w_0()
                .child(ui::text("Which AniList entry is this?", 26., theme::HEAVY))
                .child(
                    ui::text(
                        format!(
                            "Your progress in {} goes to the one you pick.",
                            view.series.title
                        ),
                        14.,
                        theme::BODY,
                    )
                    .text_color(c.muted),
                ),
        )
        .child(close);
    let note = |s: String, ink: Color| {
        ui::text(s, 14., theme::BODY)
            .text_color(ink)
            .into_any_element()
    };
    let found = match &p.matches {
        None => note("Searching AniList…".into(), c.muted),
        Some(Err(e)) => note(e.clone(), c.danger),
        Some(Ok(matches)) if matches.is_empty() => note(
            format!("AniList has nothing called \"{}\".", p.title),
            c.muted,
        ),
        Some(Ok(matches)) => {
            let posters = matches.iter().enumerate().map(|(i, m)| {
                poster_card(
                    i,
                    m,
                    p.posters.get(&m.id),
                    i == p.selected,
                    current == Some(m.id),
                    series,
                )
            });
            ui::scrollable(
                "link-posters",
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(14.))
                    .pb(px(14.))
                    .children(posters),
            )
            .horizontal()
            .w_full()
            .into_any_element()
        }
    };
    let untracked = view.link.as_ref().is_some_and(|l| l.remote_id.is_none());
    let dont = ui::button(
        "link-dont",
        theme::ghost,
        Some(send(Message::Link(series, LinkChoice::DontTrack))),
    )
    .px(px(14.))
    .py(px(8.))
    .child(ui::text(
        if untracked {
            "Not tracked"
        } else {
            "Don't track it"
        },
        13.,
        theme::SEMI,
    ));
    let later = ui::button(
        "link-later",
        theme::secondary,
        Some(send(Message::LinkLater(series))),
    )
    .px(px(18.))
    .py(px(8.))
    .child(ui::text(
        if view.link.is_some() {
            "Cancel"
        } else {
            "Not now"
        },
        13.,
        theme::SEMI,
    ));
    let foot = row(16.)
        .child(dont)
        .child(ui::text("← → to choose, Enter to pick", 12., theme::BODY).text_color(c.faint))
        .child(div().flex_1())
        .child(later);
    let card = theme::floating()
        .on(div())
        .flex()
        .flex_col()
        .gap(px(24.))
        .w_full()
        .max_w(px(980.))
        .p(px(30.))
        .child(head)
        .child(found)
        .child(foot);
    let scrim = div()
        .id("link-scrim")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(32.))
        .bg(alpha(c.deep, 0.78))
        .occlude()
        .child(card);
    div()
        .relative()
        .size_full()
        .child(screen)
        .child(scrim)
        .into_any_element()
}

/// One AniList match: its poster, title and kind, outlined while it's the one ← → are on.
fn poster_card(
    i: usize,
    m: &hon_core::track::Match,
    poster: Option<&Picture>,
    selected: bool,
    current: bool,
    series: i64,
) -> AnyElement {
    let c = colors();
    let height = POSTER_WIDTH * COVER_RATIO;
    let frame = div()
        .relative()
        .flex_none()
        .w(px(POSTER_WIDTH))
        .h(px(height))
        .rounded(px(8.))
        .overflow_hidden();
    let art = match poster {
        Some(picture) => frame.child(super::common::art(picture, 8.)),
        None => frame.bg(alpha(c.text, 0.06)),
    };
    let art = art.when(current, |a| {
        a.child(
            div().absolute().top(px(8.)).right(px(8.)).child(
                theme::fill(c.accent, 100.)
                    .on(div())
                    .p(px(5.))
                    .child(ui::icon(icon::CIRCLE_CHECK, 16.).text_color(c.on_accent)),
            ),
        )
    });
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
    let label = column(4.)
        .w(px(POSTER_WIDTH))
        .child(ui::text(m.title.clone(), 14., theme::BOLD))
        .child(ui::text(kind.join(" · "), 12., theme::BODY).text_color(c.muted));
    ui::button(
        ("poster", i),
        theme::choice(selected),
        Some(send(Message::Link(series, LinkChoice::Link(m.clone())))),
    )
    // The outline is drawn inside iced's box but adds to gpui's: keep the card as wide.
    .p(px(if selected { 6. } else { 7. }))
    .flex_col()
    .items_start()
    .gap(px(10.))
    .child(art)
    .child(label)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{HeadlessAppContext, point};
    use hon_core::db::Series;

    use super::*;
    use crate::local;

    static SIBLING_RENDERS: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn a_book_in_one_file_has_no_parts() {
        let chapter = |number: &str, id: &str| ChapterRef {
            source: hon_core::model::SourceId::new(novels::SLUG, "On disk"),
            id: id.into(),
            number: ChapterNo::parse_key(number).unwrap(),
            title: None,
            published: None,
        };
        let book = [chapter("1", "1:/a.epub"), chapter("2", "2:/a.epub")];
        assert!(!in_parts(&book));
        let volumes = [chapter("1:1", "1:/a.epub"), chapter("2:1", "1:/b.epub")];
        assert!(!in_parts(&volumes));
        let downloaded = [chapter("1", "1:/a.epub"), chapter("2", "1:/b.epub")];
        assert!(in_parts(&downloaded));
    }

    /// Stands in for the shell's cached parts beside the page.
    struct Sibling;

    impl Render for Sibling {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            SIBLING_RENDERS.fetch_add(1, Ordering::Relaxed);
            div().size_full()
        }
    }

    struct Screen {
        app: App,
        sibling: Entity<Sibling>,
    }

    /// Draws the page once the screen is done rendering, as the root's [`SeriesPage`] does.
    #[derive(IntoElement)]
    struct Embed(Entity<Screen>);

    impl RenderOnce for Embed {
        fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
            let weak = self.0.downgrade();
            let find: Finder = Rc::new(move |cx| Some(&weak.upgrade()?.read(cx).app));
            page_view(&self.0, find, 1, window, cx)
        }
    }

    impl Render for Screen {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let page = Embed(cx.entity());
            div()
                .flex()
                .size_full()
                .child(
                    self.sibling
                        .clone()
                        .cached(StyleRefinement::default().w(px(244.)).h_full()),
                )
                .child(div().flex_1().h_full().child(page))
        }
    }

    /// One Piece's 1,207 chapters, open on its page.
    fn one_piece(rt: tokio::runtime::Handle) -> App {
        let mut app = App::empty(rt);
        let series = Series {
            id: 1,
            title: "One Piece".into(),
        };
        let mut view = SeriesView::new(series, HashMap::new(), Vec::new());
        view.chapters = (1..=1207)
            .map(|n| ChapterRef {
                source: local::id(),
                id: n.to_string(),
                number: ChapterNo::parse(&n.to_string()).unwrap(),
                title: Some(format!("Chapter title {n}")),
                published: None,
            })
            .collect();
        app.tabs.push(Tab {
            id: 1,
            series: view,
            reader: None,
            more: false,
            resume: false,
            open_at: None,
            opening: false,
        });
        app.active = Some(0);
        app
    }

    /// Only the chapters on screen are built; scrolling draws the page again but not what's
    /// beside it; a change elsewhere leaves the page alone, and one it shows draws it again.
    #[test]
    fn the_chapter_list_is_virtual_and_cached() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let text = Arc::new(gpui::NoopTextSystem::new());
        let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
        let app = one_piece(rt.handle().clone());
        let window = cx
            .open_window(gpui::size(px(1180.), px(900.)), |_, cx| {
                cx.new(|cx| Screen {
                    app,
                    sibling: cx.new(|_| Sibling),
                })
            })
            .unwrap();
        cx.run_until_parked();
        let count = |c: &AtomicUsize| c.load(Ordering::Relaxed);
        let built = count(&CHAPTER_ROWS);
        assert!(built > 0, "the first chapters are on screen");
        assert!(built < 60, "built {built} of 1207 rows");

        let (pages, siblings) = (count(&PAGE_RENDERS), count(&SIBLING_RENDERS));
        for _ in 0..3 {
            window
                .update(&mut cx, |_, window, cx| {
                    let wheel = gpui::ScrollEvent {
                        position: point(px(700.), px(600.)),
                        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-400.))),
                        ..Default::default()
                    };
                    window.dispatch_event(gpui::PlatformInput::Scroll(wheel), cx);
                })
                .unwrap();
            cx.run_until_parked();
        }
        assert!(
            count(&CHAPTER_ROWS) > built,
            "scrolling built the next rows"
        );
        assert!(count(&CHAPTER_ROWS) < 150, "and not all of them");
        assert!(count(&PAGE_RENDERS) > pages, "the page drew again");
        assert_eq!(count(&SIBLING_RENDERS), siblings, "its neighbour didn't");

        let pages = count(&PAGE_RENDERS);
        window
            .update(&mut cx, |s, _, cx| {
                s.app.query = "something".into();
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(count(&PAGE_RENDERS), pages, "the query isn't on the page");

        window
            .update(&mut cx, |s, _, cx| {
                s.app.newest_first = !s.app.newest_first;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(count(&PAGE_RENDERS), pages + 1, "the order is");
    }
}
