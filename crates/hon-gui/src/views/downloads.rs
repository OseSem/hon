//! Downloads: the chapter downloading, the ones waiting, and the ones that failed.

use std::rc::Rc;

use gpui::{AnyElement, IntoElement, ParentElement, SharedString, Styled, div, px};

use super::COVER_RATIO;
use hon_core::db::kind_of;

use super::common::{column, heading, meter, place, row, tip};
use super::updates::{Art, key, paged};
use crate::downloads::{Job, Msg as DownloadMsg};
use crate::theme::{self, colors, icon};
use crate::ui;
use crate::{App, Message, send};

/// A line of the Downloads page, with what it shows taken from the app.
enum Item {
    Title,
    Empty,
    Job(Box<Line>),
    FailedHeader,
}

/// A job in the queue, and its cover.
struct Line {
    job: Job,
    art: Art,
    at: Where,
    /// The first line of its part of the page.
    first: bool,
}

enum Where {
    /// Pages done of the total, once the total is known.
    Running(usize, usize),
    Waiting,
    Failed(String),
}

pub fn percent(done: usize, total: usize) -> String {
    format!("{}%", (done * 100).checked_div(total).unwrap_or(0))
}

/// The chapter downloading, the ones waiting, and the ones that failed.
pub fn downloads(app: &App) -> AnyElement {
    let q = &app.downloads;
    let line = |job: &Job, at: Where, first: bool| {
        Item::Job(Box::new(Line {
            job: job.clone(),
            art: Art::of(app, kind_of(job.series), &job.title),
            at,
            first,
        }))
    };
    let mut items = vec![(Item::Title, key(0, ()))];
    if let Some(r) = &q.running {
        items.push((
            line(&r.job, Where::Running(r.done, r.total), true),
            key(1, r.job.id),
        ));
    }
    for job in &q.waiting {
        let first = items.len() == 1;
        items.push((line(job, Where::Waiting, first), key(2, (job.id, first))));
    }
    if q.pending() == 0 {
        items.push((Item::Empty, key(3, ())));
    }
    if !q.failed.is_empty() {
        items.push((Item::FailedHeader, key(4, ())));
    }
    for (i, (job, error)) in q.failed.iter().enumerate() {
        items.push((
            line(job, Where::Failed(error.clone()), i == 0),
            key(5, (job.id, error, i == 0)),
        ));
    }
    let (items, keys): (Vec<_>, Vec<_>) = items.into_iter().unzip();
    let items = Rc::new(items);
    paged("page:downloads", app, keys, move |i| match &items[i] {
        Item::Title => ui::text("Downloads", 38., theme::BLACK).into_any_element(),
        Item::Empty => div()
            .pt(px(22.))
            .child(
                ui::text(
                    "Nothing is downloading. Downloaded chapters are under Library, On disk.",
                    15.,
                    theme::BODY,
                )
                .text_color(colors().muted),
            )
            .into_any_element(),
        Item::FailedHeader => failed_header(),
        Item::Job(line) => job(line),
    })
}

/// A job's line: its cover, its name, where it is under that, and its buttons.
fn job(line: &Line) -> AnyElement {
    let c = colors();
    let job = &line.job;
    let chapter = |rest: &str| {
        ui::text(
            format!("{}{rest}", place(job.chapter.number)),
            13.,
            theme::BODY,
        )
        .text_color(c.muted)
    };
    let cancel = |label| {
        round(
            ("download-cancel", job.id),
            icon::CLOSE,
            DownloadMsg::Cancel(job.id),
            label,
        )
    };
    let (detail, end) = match &line.at {
        Where::Running(done, total) => {
            let pages = if *total == 0 {
                "Finding its pages".to_string()
            } else {
                format!("Page {done} of {total}")
            };
            let detail = column(8.)
                .child(
                    row(12.)
                        .child(chapter(""))
                        .child(ui::text(pages, 12., theme::BODY).text_color(c.faint)),
                )
                .child(div().w_full().max_w(px(420.)).child(meter(
                    *done as u32,
                    (*total).max(1) as u32,
                    theme::vivid(line.art.color),
                    4.,
                )));
            (detail, vec![cancel("Stop")])
        }
        Where::Waiting => (
            column(0.).child(chapter(" · waiting")),
            vec![cancel("Take off the queue")],
        ),
        Where::Failed(error) => {
            let detail = column(3.).child(chapter("")).child(
                ui::text(SharedString::from(error.clone()), 12., theme::BODY).text_color(c.faint),
            );
            let retry = round(
                ("download-retry", job.id),
                icon::REFRESH,
                DownloadMsg::Retry(job.id),
                "Try again",
            );
            (detail, vec![retry, cancel("Forget it")])
        }
    };
    // The gaps iced's columns left: 22 points under the title, 12 under the failed
    // heading, and 2 between lines.
    let above = match (&line.at, line.first) {
        (Where::Failed(_), true) => 12.,
        (_, true) => 22.,
        _ => 2.,
    };
    row(16.)
        .mt(px(above))
        .px(px(12.))
        .py(px(8.))
        .child(line.art.draw(14., 5.).w(px(40.)).h(px(40. * COVER_RATIO)))
        .child(
            column(5.)
                .flex_1()
                .min_w_0()
                .child(
                    ui::text(SharedString::from(job.title.clone()), 15., theme::BOLD)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                )
                .child(detail),
        )
        .children(end)
        .into_any_element()
}

fn round(
    id: (&'static str, u64),
    glyph: char,
    msg: DownloadMsg,
    label: &'static str,
) -> AnyElement {
    tip(
        ui::button(
            id,
            theme::round_icon(false),
            Some(send(Message::Download(msg))),
        )
        .p(px(9.))
        .child(ui::icon(glyph, 15.)),
        label,
    )
    .into_any_element()
}

fn failed_header() -> AnyElement {
    let clear = ui::button(
        "downloads-clear",
        theme::secondary,
        Some(send(Message::Download(DownloadMsg::ClearFailed))),
    )
    .px(px(16.))
    .py(px(7.))
    .child(ui::text("Clear", 13., theme::SEMI));
    row(0.)
        .pt(px(22.))
        .child(heading(Some(icon::ALERT), "Failed").flex_1().min_w_0())
        .child(clear)
        .into_any_element()
}
