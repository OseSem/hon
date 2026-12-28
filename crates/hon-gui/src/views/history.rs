//! History: every series read, most recently first, under the day it was last read.
//!
//! A day's name is shorter than a series' row, so the page is a gpui `list` (rows of any
//! height, only those on screen built) rather than `ui::rows`, which needs one height for
//! all. The page's title is its first line, so the whole page scrolls, as under iced. The
//! list's state lives in the page's element state: leaving the screen drops it, and coming
//! back starts at the top.

use std::rc::Rc;

use gpui::{
    AnyElement, IntoElement, ListAlignment, ListState, ParentElement, RenderOnce, SharedString,
    Styled, Window, div, list, px,
};

use super::common::{
    column, content_width, day_label, day_of, entry_status, row, scroll_page, time_of,
};
use super::library::{Art, ROW_GAP, ROW_H, title_lines};
use crate::theme::{self, colors, icon};
use crate::ui;
use crate::{App, Message, send};

/// A line of the page.
enum Line {
    Title,
    Day { label: String, first: bool },
    Read(Read),
}

struct Read {
    id: i64,
    title: String,
    status: String,
    time: String,
    art: Art,
    last: bool,
}

/// Every series read, most recently first, under the day it was last read: whether or not
/// it's in the library, as Mihon's history is.
pub fn history(app: &App) -> AnyElement {
    if app.library.is_empty() {
        return scroll_page(
            "page:history",
            column(22.).child(title()).child(
                ui::text(
                    "Series you read show up here, newest first.",
                    15.,
                    theme::BODY,
                )
                .text_color(colors().muted),
            ),
        );
    }
    let mut lines = vec![Line::Title];
    let mut day = None;
    for (i, e) in app.library.iter().enumerate() {
        let this = day_of(e.progress.updated_at);
        if day.as_ref() != Some(&this) {
            lines.push(Line::Day {
                label: day_label(&this),
                first: day.is_none(),
            });
            day = Some(this);
        }
        lines.push(Line::Read(Read {
            id: e.series.id,
            title: e.series.title.clone(),
            status: entry_status(e),
            time: time_of(e.progress.updated_at),
            art: Art::of(app, e.series.kind(), &e.series.title),
            last: i + 1 == app.library.len(),
        }));
    }
    Lines {
        lines: lines.into(),
        width: content_width(app),
    }
    .into_any_element()
}

fn title() -> gpui::Div {
    ui::text("History", 38., theme::BLACK)
}

#[derive(IntoElement)]
struct Lines {
    lines: Rc<[Line]>,
    width: f32,
}

/// The list's state, and the kinds of line it was measured for.
struct Kept {
    list: ListState,
    shape: Vec<u8>,
}

fn shape(lines: &[Line]) -> Vec<u8> {
    lines
        .iter()
        .map(|l| match l {
            Line::Title => 0,
            Line::Day { first: true, .. } => 1,
            Line::Day { first: false, .. } => 2,
            Line::Read(Read { last: false, .. }) => 3,
            Line::Read(Read { last: true, .. }) => 4,
        })
        .collect()
}

impl RenderOnce for Lines {
    fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let shape = shape(&self.lines);
        let count = self.lines.len();
        let kept = window.use_keyed_state("history-lines", cx, |_, _| Kept {
            list: ListState::new(count, ListAlignment::Top, px(400.)),
            shape: shape.clone(),
        });
        let state = kept.update(cx, |k, _| {
            if k.list.item_count() != count {
                k.list.reset(count);
            } else if k.shape != shape {
                k.list.remeasure();
            }
            k.shape = shape;
            k.list.clone()
        });
        let lines = self.lines;
        let width = self.width;
        div()
            .relative()
            .size_full()
            .child(
                list(state.clone(), move |i, _, _| {
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(div().w(px(width)).flex_none().child(line(&lines[i])))
                        .into_any_element()
                })
                .size_full(),
            )
            .child(ui::scroll::Bar::new("history-bar", state))
    }
}

fn line(l: &Line) -> AnyElement {
    let c = colors();
    match l {
        Line::Title => div()
            .pt(px(12.))
            .pb(px(22.))
            .child(title())
            .into_any_element(),
        Line::Day { label, first } => div()
            .pt(px(if *first { 0. } else { 18. }))
            .pb(px(6. + ROW_GAP))
            .pl(px(12.))
            .child(
                ui::text(SharedString::from(label.clone()), 14., theme::BOLD).text_color(c.muted),
            )
            .into_any_element(),
        Line::Read(r) => {
            let open = send(Message::OpenEntry {
                id: r.id,
                read: true,
            });
            // The row under it opens the series' page; this button mustn't as well.
            let resume: ui::Handler = std::rc::Rc::new(move |window, cx| {
                cx.stop_propagation();
                open(window, cx);
            });
            let resume = ui::tip(
                ui::button(
                    ("resume", r.id as u64),
                    theme::round_icon(false),
                    Some(resume),
                )
                .p(px(10.))
                .child(ui::icon(icon::PLAY, 15.)),
                "Continue reading",
            );
            let content = row(18.)
                .w_full()
                .child(r.art.thumb(&r.title))
                .child(title_lines(&r.title, &r.status))
                .child(
                    ui::text(SharedString::from(r.time.clone()), 12., theme::BODY)
                        .text_color(c.faint)
                        .whitespace_nowrap()
                        .flex_none(),
                )
                .child(resume);
            div()
                .pb(px(if r.last { 72. } else { ROW_GAP }))
                .child(
                    ui::button(
                        ("history", r.id as u64),
                        theme::row,
                        Some(send(Message::OpenEntry {
                            id: r.id,
                            read: false,
                        })),
                    )
                    .w_full()
                    .h(px(ROW_H))
                    .px(px(12.))
                    .overflow_hidden()
                    .child(content),
                )
                .into_any_element()
        }
    }
}
