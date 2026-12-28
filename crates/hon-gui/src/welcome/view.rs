//! The welcome's screens: one card at a time, centered, with the steps marked above it and
//! Back and Continue below.

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, Div, IntoElement, ParentElement, SharedString, Styled, div, px};

use super::{Msg, Step, Welcome};
use crate::settings::Mode;
use crate::theme::source::Theme as _;
use crate::theme::{self, Color, alpha, colors, icon};
use crate::ui;
use crate::views::common::{column, row, setting, switch};
use crate::views::settings::{look_cards, look_switches};
use crate::{App, Folder, Message, Pref, send, send_with};

const WIDTH: f32 = 680.0;

pub fn view(app: &App, w: &Welcome) -> AnyElement {
    let body = match w.step {
        Step::Hello => return framed(hello()),
        Step::Look => look(app, w),
        Step::Reading => reading(app, w),
        Step::Library => library(app),
        Step::Sources => sources(app),
        Step::Done => done(app),
    };
    // The steps and the buttons stay put; what's between them scrolls when it's tall.
    let body = ui::scrollable("page:welcome", div().w_full().pr(px(14.)).child(body))
        .w_full()
        .flex_1()
        .min_h_0();
    let content = column(28.)
        .w_full()
        .max_w(px(WIDTH + 14.))
        .h_full()
        .max_h(px(860.))
        .child(dots(w.step))
        .child(body)
        .child(footer(app, w));
    framed(content.into_any_element())
}

/// The welcome fills the window, its content centered.
fn framed(content: AnyElement) -> AnyElement {
    theme::page()
        .on(div())
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .pt(px(48.))
        .pr(px(32.))
        .pb(px(32.))
        .pl(px(32.))
        .child(content)
        .into_any_element()
}

fn hello() -> AnyElement {
    let c = colors();
    let mut covers = div().flex().flex_row().items_end().gap(px(14.));
    for (hue, tall) in [
        (Color::from_rgb(0.85, 0.25, 0.3), 118.),
        (Color::from_rgb(0.95, 0.6, 0.2), 140.),
        (Color::from_rgb(0.2, 0.45, 0.85), 160.),
        (Color::from_rgb(0.3, 0.7, 0.4), 140.),
        (Color::from_rgb(0.6, 0.35, 0.8), 118.),
    ] {
        covers = covers.child(
            theme::shadow(10.)
                .on(div())
                .flex_none()
                .w(px(tall * 0.7))
                .h(px(tall))
                .child(theme::rounded_wash(Some(hue), 10.).on(div()).size_full()),
        );
    }
    let start = ui::button(
        "get-started",
        theme::primary,
        Some(send(Message::Welcome(Msg::Next))),
    )
    .px(px(30.))
    .py(px(14.))
    .gap(px(10.))
    .child(ui::text("Get started", 16., theme::BOLD))
    .child(ui::icon(icon::PLAY, 14.));
    column(40.)
        .w_full()
        .items_center()
        .child(covers)
        .child(
            column(6.)
                .items_center()
                .child(ui::text("hon", 96., theme::BLACK))
                .child(
                    ui::text(
                        "Manga and light novels from your folders and your sources, read the way you \
                         like.",
                        18.,
                        theme::BODY,
                    )
                    .text_color(c.muted)
                    .text_center(),
                ),
        )
        .child(start)
        .into_any_element()
}

/// The steps after the hello, the current one drawn long in the accent.
fn dots(step: Step) -> Div {
    let c = colors();
    let mut dots = row(6.).flex_none();
    for s in &Step::ALL[1..] {
        let (width, color) = match s.cmp(&step) {
            std::cmp::Ordering::Equal => (26.0, c.accent),
            std::cmp::Ordering::Less => (8.0, alpha(c.text, 0.45)),
            std::cmp::Ordering::Greater => (8.0, alpha(c.text, 0.14)),
        };
        dots = dots.child(div().w(px(width)).h(px(8.)).rounded(px(4.)).bg(color));
    }
    dots
}

fn heading(title: &'static str, line: &'static str) -> Div {
    column(8.)
        .child(ui::text(title, 34., theme::BLACK))
        .child(ui::text(line, 15., theme::BODY).text_color(colors().muted))
}

fn footer(app: &App, w: &Welcome) -> Div {
    let c = colors();
    let back = ui::button(
        "welcome-back",
        theme::ghost,
        Some(send(Message::Welcome(Msg::Back))),
    )
    .px(px(18.))
    .py(px(11.))
    .gap(px(8.))
    .child(ui::icon(icon::LEFT, 14.))
    .child(ui::text("Back", 14., theme::BOLD));
    let waiting = w.waiting_for();
    let skippable = match w.step {
        Step::Library => app.library_folders().is_empty(),
        Step::Sources => repos(app) == 0 && app.plugin_sources().is_empty(),
        _ => false,
    };
    let (label, msg) = match w.step {
        Step::Done => ("Open hon", Message::WelcomeDone),
        _ if skippable => ("Skip", Message::Welcome(Msg::Next)),
        _ => ("Continue", Message::Welcome(Msg::Next)),
    };
    let style = if skippable {
        theme::secondary
    } else {
        theme::primary
    };
    let next = ui::button("welcome-next", style, waiting.is_none().then(|| send(msg)))
        .px(px(26.))
        .py(px(11.))
        .child(ui::text(label, 14., theme::BOLD));
    let right = row(14.)
        .when_some(waiting, |r, why| {
            r.child(ui::text(why, 13., theme::BODY).text_color(c.faint))
        })
        .child(next);
    row(0.)
        .w_full()
        .flex_none()
        .child(back)
        .child(div().flex_1())
        .child(right)
}

fn look(app: &App, w: &Welcome) -> AnyElement {
    column(22.)
        .child(heading(
            "Pick a look",
            "Change it any time in Settings. Pick a card to try it.",
        ))
        .child(look_cards(app, w.looked))
        .child(super::preview())
        .child(look_switches(app))
        .into_any_element()
}

/// A tiny diagram for a reading choice: pages as small cards, in the order they're read.
fn pages(mode: Mode, right_to_left: bool) -> Div {
    let c = colors();
    let page = |n: &'static str, w: f32, h: f32| {
        div()
            .w(px(w))
            .h(px(h))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .bg(alpha(c.text, 0.12))
            .child(ui::text(n, 11., theme::BOLD).text_color(c.muted))
    };
    match mode {
        Mode::Strip => column(3.)
            .child(page("1", 34., 22.))
            .child(page("2", 34., 22.))
            .child(page("3", 34., 22.)),
        Mode::Pages => {
            let order = if right_to_left {
                ["2", "1"]
            } else {
                ["1", "2"]
            };
            row(3.)
                .child(page(order[0], 30., 44.))
                .child(page(order[1], 30., 44.))
        }
    }
}

/// A choice drawn as a card. The outline is drawn inside the padding, as iced drew it, so
/// picking one doesn't move what's in it.
fn option(
    id: &'static str,
    diagram: Div,
    title: &'static str,
    line: &'static str,
    on: bool,
    msg: Message,
) -> AnyElement {
    let edge = if on { 2. } else { 1. };
    ui::button(id, theme::choice(on), Some(send(msg)))
        .flex_1()
        .min_w_0()
        .px(px(18. - edge))
        .py(px(14. - edge))
        .gap(px(16.))
        .child(
            div()
                .w(px(64.))
                .h(px(76.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(diagram),
        )
        .child(
            column(4.)
                .flex_1()
                .min_w_0()
                .child(ui::text(title, 16., theme::BOLD))
                .child(ui::text(line, 13., theme::BODY).text_color(colors().muted)),
        )
        .into_any_element()
}

fn arrow(right_to_left: bool) -> Div {
    let label = if right_to_left { "3  2  1" } else { "1  2  3" };
    let glyph = if right_to_left {
        icon::ARROW_LEFT
    } else {
        icon::ARROW_RIGHT
    };
    column(4.)
        .items_center()
        .child(ui::text(label, 15., theme::HEAVY).whitespace_nowrap())
        .child(ui::icon(glyph, 18.).text_color(colors().accent))
}

fn reading(app: &App, w: &Welcome) -> AnyElement {
    let r = &app.prefs.reader;
    let mode_on = |m| w.picked_mode && r.mode == m;
    let order_on = |rtl| w.picked_order && r.right_to_left == rtl;
    let label = |t: &'static str| ui::text(t, 13., theme::BOLD).text_color(colors().muted);
    let pair =
        |a: AnyElement, b: AnyElement| div().flex().flex_row().gap(px(12.)).child(a).child(b);
    column(24.)
        .child(heading(
            "How do you read?",
            "The reader starts this way. Each chapter can still be read either way.",
        ))
        .child(column(10.).child(label("Show chapters as")).child(pair(
            option(
                "mode-strip",
                pages(Mode::Strip, r.right_to_left),
                "A strip",
                "One long page you scroll, as webtoons are made.",
                mode_on(Mode::Strip),
                Message::Pref(Pref::Mode(Mode::Strip)),
            ),
            option(
                "mode-pages",
                pages(Mode::Pages, r.right_to_left),
                "Pages",
                "Turned one by one, like a printed volume.",
                mode_on(Mode::Pages),
                Message::Pref(Pref::Mode(Mode::Pages)),
            ),
        )))
        .child(column(10.).child(label("Page order")).child(pair(
            option(
                "order-rtl",
                arrow(true),
                "Right to left",
                "As manga is printed.",
                order_on(true),
                Message::Pref(Pref::RightToLeft(true)),
            ),
            option(
                "order-ltr",
                arrow(false),
                "Left to right",
                "As most comics and webtoons.",
                order_on(false),
                Message::Pref(Pref::RightToLeft(false)),
            ),
        )))
        .into_any_element()
}

fn library(app: &App) -> AnyElement {
    let c = colors();
    let mut rows = column(8.);
    let folders = app.config().map(|c| c.library.clone()).unwrap_or_default();
    for (i, dir) in folders.iter().enumerate() {
        let found = app
            .shelf_local
            .iter()
            .filter(|l| l.series.path().starts_with(dir))
            .count();
        let found = match found {
            0 => "Nothing found yet".to_string(),
            1 => "1 series".to_string(),
            n => format!("{n} series"),
        };
        rows = rows.child(
            theme::fill(c.surface, 12.)
                .on(row(14.))
                .px(px(16.))
                .py(px(12.))
                .child(ui::icon(icon::FOLDER, 16.).text_color(c.accent))
                .child(
                    column(2.)
                        .flex_1()
                        .min_w_0()
                        .child(ui::text(hon::config::collapse_home(dir), 14., theme::SEMI))
                        .child(ui::text(found, 12., theme::BODY).text_color(c.muted)),
                )
                .child(
                    ui::button(
                        ("remove-folder", i),
                        theme::round_icon(false),
                        Some(send(Message::RemoveFolder(i))),
                    )
                    .p(px(7.))
                    .child(ui::icon(icon::CLOSE, 13.)),
                ),
        );
    }
    let add = ui::button(
        "add-folder",
        theme::secondary,
        Some(send(Message::PickFolder(Folder::Library))),
    )
    .px(px(20.))
    .py(px(11.))
    .gap(px(9.))
    .child(ui::icon(icon::FOLDER_PLUS, 15.))
    .child(ui::text("Add a folder", 14., theme::BOLD));
    let change = ui::button(
        "change-downloads",
        theme::ghost,
        Some(send(Message::PickFolder(Folder::Downloads))),
    )
    .px(px(12.))
    .py(px(6.))
    .child(ui::text("Change", 13., theme::SEMI));
    column(18.)
        .child(heading(
            "Add your library",
            "Folders with your manga, comics and light novels. hon keeps an eye on them for \
             new chapters.",
        ))
        .child(rows)
        .child(div().flex().child(add))
        .child(
            row(10.)
                .child(ui::icon(icon::DOWNLOADED, 14.).text_color(c.faint))
                .child(
                    ui::text(
                        format!(
                            "Downloads go to {}",
                            hon::config::collapse_home(&app.download_dir())
                        ),
                        13.,
                        theme::BODY,
                    )
                    .text_color(c.faint)
                    .flex_1()
                    .min_w_0(),
                )
                .child(change),
        )
        .into_any_element()
}

fn repos(app: &App) -> usize {
    app.sources_page
        .as_ref()
        .map(|p| p.repo_count())
        .unwrap_or_default()
}

/// A line with a check before it, for what's set up already.
fn done_line(line: String) -> Div {
    let c = colors();
    row(10.)
        .child(ui::icon(icon::CIRCLE_CHECK, 15.).text_color(c.success))
        .child(ui::text(line, 13., theme::BODY).text_color(c.muted))
}

fn sources(app: &App) -> AnyElement {
    let c = colors();
    let form = match &app.sources_page {
        Some(page) => page.add_form(),
        None => ui::text(
            "Sources can't be set up: hon's data couldn't be opened.",
            13.,
            theme::BODY,
        )
        .text_color(c.danger)
        .into_any_element(),
    };
    let added = repos(app);
    let installed = app.plugin_sources();
    let after = if !installed.is_empty() {
        let names: Vec<String> = installed
            .iter()
            .map(|s| s.id().name().to_string())
            .collect();
        Some(done_line(format!(
            "Installed already: {}.",
            names.join(", ")
        )))
    } else if added > 0 {
        Some(done_line(if added == 1 {
            "1 repo added. Install its sources on the Sources page.".to_string()
        } else {
            format!("{added} repos added. Install their sources on the Sources page.")
        }))
    } else {
        None
    };
    column(18.)
        .child(heading(
            "Add a source repo",
            "Sources search sites for manga and light novels. They come from repos other \
             people keep up, and hon shows what they find.",
        ))
        .child(form)
        .children(after)
        .into_any_element()
}

fn done(app: &App) -> AnyElement {
    let c = colors();
    let r = &app.prefs.reader;
    let folders = app.library_folders().len();
    let installed = app.plugin_sources().len();
    let count = |n: usize, one: &str, many: &str| match n {
        0 => "None yet".to_string(),
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let fact = |name: &'static str, value: String| {
        row(0.)
            .items_start()
            .py(px(12.))
            .child(
                ui::text(name, 14., theme::BODY)
                    .text_color(c.muted)
                    .w(px(120.))
                    .flex_none(),
            )
            .child(ui::text(SharedString::from(value), 14., theme::SEMI))
    };
    let reading = format!(
        "{} · {}",
        if r.mode == Mode::Strip {
            "Strip"
        } else {
            "Pages"
        },
        if r.right_to_left {
            "Right to left"
        } else {
            "Left to right"
        }
    );
    let summary = theme::fill(c.surface, 12.)
        .on(div())
        .self_start()
        .flex()
        .flex_col()
        .px(px(20.))
        .py(px(4.))
        .child(fact("Look", app.prefs.theme.name()))
        .child(fact("Reading", reading))
        .child(fact("Library", count(folders, "folder", "folders")))
        .child(fact("Sources", count(installed, "source", "sources")));
    column(20.)
        .child(heading(
            "You're set",
            "Here's how hon starts. All of it is in Settings.",
        ))
        .child(summary)
        .when(folders == 0 && installed == 0, |col| {
            col.child(
                ui::text(
                    "With no folders or sources, the library starts empty. Add either from \
                     Settings or Sources.",
                    13.,
                    theme::BODY,
                )
                .text_color(c.faint),
            )
        })
        .child(setting(
            "Covers from AniList",
            "hon looks titles up on AniList for their covers and artwork.",
            switch(
                "covers",
                app.prefs.covers,
                send_with(|on| Message::Pref(Pref::Covers(on))),
            ),
        ))
        .into_any_element()
}
