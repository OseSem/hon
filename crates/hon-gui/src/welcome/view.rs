//! The welcome's screens: one card at a time, centered, with the steps marked above it and
//! Back and Continue below.

use iced::widget::{Column, Row, button, column, container, row, scrollable, space, text};
use iced::{Alignment, Color, Element, Length, Padding};

use super::{Msg, Step, Welcome};
use crate::settings::Mode;
use crate::theme::{self, colors, icon};
use crate::{App, Folder, Message, Pref, views};

const WIDTH: f32 = 680.0;

pub fn view<'a>(app: &'a App, w: &'a Welcome) -> Element<'a, Message> {
    let body: Element<'a, Message> = match w.step {
        Step::Hello => return framed(hello()),
        Step::Look => look(app, w),
        Step::Reading => reading(app, w),
        Step::Library => library(app),
        Step::Sources => sources(app),
        Step::Done => done(app),
    };
    // The steps and the buttons stay put; what's between them scrolls when it's tall.
    let body = scrollable(container(body).padding(Padding {
        right: 14.0,
        ..Padding::ZERO
    }))
    .height(Length::Fill)
    .style(theme::scroll);
    let content = column![dots(w.step), body, footer(app, w)]
        .spacing(28)
        .height(Length::Fill);
    framed(
        container(content)
            .max_width(WIDTH + 14.0)
            .max_height(860.0)
            .into(),
    )
}

/// The welcome fills the window, opaque even over glass, its content centered.
fn framed(content: Element<'_, Message>) -> Element<'_, Message> {
    container(content)
        .center(Length::Fill)
        .padding(Padding {
            top: 48.0,
            right: 32.0,
            bottom: 32.0,
            left: 32.0,
        })
        .style(theme::opaque)
        .into()
}

fn hello<'a>() -> Element<'a, Message> {
    let c = colors();
    let mut covers = Row::new().spacing(14).align_y(Alignment::End);
    for (i, hue) in [
        Color::from_rgb(0.85, 0.25, 0.3),
        Color::from_rgb(0.95, 0.6, 0.2),
        Color::from_rgb(0.2, 0.45, 0.85),
        Color::from_rgb(0.3, 0.7, 0.4),
        Color::from_rgb(0.6, 0.35, 0.8),
    ]
    .into_iter()
    .enumerate()
    {
        let tall = [118.0, 140.0, 160.0, 140.0, 118.0][i];
        covers = covers.push(
            container(
                container(space())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(theme::rounded_wash(Some(hue), 10.0)),
            )
            .width(tall * 0.7)
            .height(tall)
            .style(theme::shadow(10.0)),
        );
    }
    let start = button(
        row![
            text("Get started").font(theme::BOLD).size(16),
            icon(icon::PLAY, 14.0)
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .on_press(Message::Welcome(Msg::Next))
    .padding([14, 30])
    .style(theme::primary);
    column![
        covers,
        column![
            row![
                text("hon").font(theme::BLACK).size(96),
                text(".").font(theme::BLACK).size(96).color(c.accent),
            ],
            text("Manga and comics from your folders and your sources, read the way you like.")
                .size(18)
                .color(c.muted)
                .align_x(Alignment::Center),
        ]
        .spacing(6)
        .align_x(Alignment::Center),
        start,
    ]
    .spacing(40)
    .align_x(Alignment::Center)
    .width(Length::Fill)
    .into()
}

/// The steps after the hello, the current one drawn long in the accent.
fn dots<'a>(step: Step) -> Element<'a, Message> {
    let c = colors();
    let mut dots = Row::new().spacing(6).align_y(Alignment::Center);
    for s in &Step::ALL[1..] {
        let (width, color) = match s.cmp(&step) {
            std::cmp::Ordering::Equal => (26.0, c.accent),
            std::cmp::Ordering::Less => (8.0, theme::alpha(c.text, 0.45)),
            std::cmp::Ordering::Greater => (8.0, theme::alpha(c.text, 0.14)),
        };
        dots = dots.push(
            container(space())
                .width(width)
                .height(8)
                .style(theme::fill(color, 4.0)),
        );
    }
    dots.into()
}

fn heading<'a>(title: &'a str, line: &'a str) -> Element<'a, Message> {
    column![
        text(title).font(theme::BLACK).size(34),
        text(line).size(15).color(colors().muted),
    ]
    .spacing(8)
    .into()
}

fn footer<'a>(app: &'a App, w: &'a Welcome) -> Element<'a, Message> {
    let c = colors();
    let back = button(
        row![
            icon(icon::LEFT, 14.0),
            text("Back").font(theme::BOLD).size(14)
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .on_press(Message::Welcome(Msg::Back))
    .padding([11, 18])
    .style(theme::ghost);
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
    let next = button(text(label).font(theme::BOLD).size(14))
        .on_press_maybe(waiting.is_none().then_some(msg))
        .padding([11, 26])
        .style(if skippable {
            theme::secondary
        } else {
            theme::primary
        });
    let mut right = Row::new().spacing(14).align_y(Alignment::Center);
    if let Some(why) = waiting {
        right = right.push(text(why).size(13).color(c.faint));
    }
    right = right.push(next);
    row![back, space().width(Length::Fill), right]
        .align_y(Alignment::Center)
        .into()
}

fn look<'a>(app: &'a App, w: &'a Welcome) -> Element<'a, Message> {
    column![
        heading(
            "Pick a look",
            "Change it any time in Settings. Pick a card to try it."
        ),
        views::look_cards(app, w.looked),
        super::preview(),
        views::look_switches(app),
    ]
    .spacing(22)
    .into()
}

/// A tiny diagram for a reading choice: pages as small cards, in the order they're read.
fn pages<'a>(mode: Mode, right_to_left: bool) -> Element<'a, Message> {
    let c = colors();
    let page = |n: &'a str, w: f32, h: f32| {
        container(text(n).font(theme::BOLD).size(11).color(c.muted))
            .center(Length::Fixed(w))
            .height(h)
            .style(theme::fill(theme::alpha(c.text, 0.12), 3.0))
    };
    match mode {
        Mode::Strip => column![
            page("1", 34.0, 22.0),
            page("2", 34.0, 22.0),
            page("3", 34.0, 22.0)
        ]
        .spacing(3)
        .into(),
        Mode::Pages => {
            let order = if right_to_left {
                ["2", "1"]
            } else {
                ["1", "2"]
            };
            row![page(order[0], 30.0, 44.0), page(order[1], 30.0, 44.0)]
                .spacing(3)
                .into()
        }
    }
}

fn option<'a>(
    diagram: Element<'a, Message>,
    title: &'a str,
    line: &'a str,
    on: bool,
    msg: Message,
) -> Element<'a, Message> {
    button(
        row![
            container(diagram).center_x(64).center_y(76),
            column![
                text(title).font(theme::BOLD).size(16),
                text(line).size(13).color(colors().muted),
            ]
            .spacing(4)
            .width(Length::Fill),
        ]
        .spacing(16)
        .align_y(Alignment::Center),
    )
    .on_press(msg)
    .padding([14, 18])
    .width(Length::Fill)
    .style(theme::choice(on))
    .into()
}

fn arrow<'a>(right_to_left: bool) -> Element<'a, Message> {
    let c = colors();
    let label = if right_to_left { "3  2  1" } else { "1  2  3" };
    column![
        text(label).font(theme::HEAVY).size(15),
        icon(
            if right_to_left {
                icon::ARROW_LEFT
            } else {
                icon::ARROW_RIGHT
            },
            18.0
        )
        .color(c.accent),
    ]
    .spacing(4)
    .align_x(Alignment::Center)
    .into()
}

fn reading<'a>(app: &'a App, w: &'a Welcome) -> Element<'a, Message> {
    let r = &app.prefs.reader;
    let mode_on = |m| w.picked_mode && r.mode == m;
    let order_on = |rtl| w.picked_order && r.right_to_left == rtl;
    let label = |t: &'a str| text(t).font(theme::BOLD).size(13).color(colors().muted);
    column![
        heading(
            "How do you read?",
            "The reader starts this way. Each chapter can still be read either way."
        ),
        column![
            label("Show chapters as"),
            row![
                option(
                    pages(Mode::Strip, r.right_to_left),
                    "A strip",
                    "One long page you scroll, as webtoons are made.",
                    mode_on(Mode::Strip),
                    Message::Pref(Pref::Mode(Mode::Strip)),
                ),
                option(
                    pages(Mode::Pages, r.right_to_left),
                    "Pages",
                    "Turned one by one, like a printed volume.",
                    mode_on(Mode::Pages),
                    Message::Pref(Pref::Mode(Mode::Pages)),
                ),
            ]
            .spacing(12),
        ]
        .spacing(10),
        column![
            label("Page order"),
            row![
                option(
                    arrow(true),
                    "Right to left",
                    "As manga is printed.",
                    order_on(true),
                    Message::Pref(Pref::RightToLeft(true)),
                ),
                option(
                    arrow(false),
                    "Left to right",
                    "As most comics and webtoons.",
                    order_on(false),
                    Message::Pref(Pref::RightToLeft(false)),
                ),
            ]
            .spacing(12),
        ]
        .spacing(10),
    ]
    .spacing(24)
    .into()
}

fn library(app: &App) -> Element<'_, Message> {
    let c = colors();
    let mut rows = Column::new().spacing(8);
    let folders = app.config().map(|c| c.library.clone()).unwrap_or_default();
    for (i, dir) in folders.iter().enumerate() {
        let found = app
            .shelf_local
            .iter()
            .filter(|l| l.series.path.starts_with(dir))
            .count();
        let found = match found {
            0 => "Nothing found yet".to_string(),
            1 => "1 series".to_string(),
            n => format!("{n} series"),
        };
        rows = rows.push(
            container(
                row![
                    icon(icon::FOLDER, 16.0).color(c.accent),
                    column![
                        text(hon::config::collapse_home(dir))
                            .font(theme::SEMI)
                            .size(14),
                        text(found).size(12).color(c.muted),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(icon(icon::CLOSE, 13.0))
                        .on_press(Message::RemoveFolder(i))
                        .padding(7)
                        .style(theme::round_icon(false)),
                ]
                .spacing(14)
                .align_y(Alignment::Center),
            )
            .padding([12, 16])
            .style(theme::fill(c.surface, 12.0)),
        );
    }
    let add = button(
        row![
            icon(icon::FOLDER_PLUS, 15.0),
            text("Add a folder").font(theme::BOLD).size(14)
        ]
        .spacing(9)
        .align_y(Alignment::Center),
    )
    .on_press(Message::PickFolder(Folder::Library))
    .padding([11, 20])
    .style(theme::secondary);
    let downloads = app.download_dir();
    let change = button(text("Change").font(theme::SEMI).size(13))
        .on_press(Message::PickFolder(Folder::Downloads))
        .padding([6, 12])
        .style(theme::ghost);
    column![
        heading(
            "Add your comics",
            "Folders with your manga and comics. hon keeps an eye on them for new chapters."
        ),
        rows,
        add,
        row![
            icon(icon::DOWNLOADED, 14.0).color(c.faint),
            text(format!(
                "Downloads go to {}",
                hon::config::collapse_home(&downloads)
            ))
            .size(13)
            .color(c.faint)
            .width(Length::Fill),
            change,
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    ]
    .spacing(18)
    .into()
}

fn repos(app: &App) -> usize {
    app.sources_page
        .as_ref()
        .map(|p| p.repo_count())
        .unwrap_or_default()
}

fn sources(app: &App) -> Element<'_, Message> {
    let c = colors();
    let form = match &app.sources_page {
        Some(page) => page.add_form().map(Message::Sources),
        None => text("Sources can't be set up: hon's data couldn't be opened.")
            .size(13)
            .color(c.danger)
            .into(),
    };
    let added = repos(app);
    let mut col = column![
        heading(
            "Add a source repo",
            "Sources search sites for manga. They come from repos other people keep up, \
             and hon shows what they find."
        ),
        form,
    ]
    .spacing(18);
    let installed = app.plugin_sources();
    if !installed.is_empty() {
        let names: Vec<String> = installed
            .iter()
            .map(|s| s.id().name().to_string())
            .collect();
        col = col.push(
            row![
                icon(icon::CIRCLE_CHECK, 15.0).color(c.success),
                text(format!("Installed already: {}.", names.join(", ")))
                    .size(13)
                    .color(c.muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    } else if added > 0 {
        col = col.push(
            row![
                icon(icon::CIRCLE_CHECK, 15.0).color(c.success),
                text(if added == 1 {
                    "1 repo added. Install its sources on the Sources page.".to_string()
                } else {
                    format!("{added} repos added. Install their sources on the Sources page.")
                })
                .size(13)
                .color(c.muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }
    col.into()
}

fn done(app: &App) -> Element<'_, Message> {
    let c = colors();
    let r = &app.prefs.reader;
    let folders = app.library_folders().len();
    let installed = app.plugin_sources().len();
    let count = |n: usize, one: &str, many: &str| match n {
        0 => "None yet".to_string(),
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let fact = |name: &'static str, value: String| -> Element<'_, Message> {
        row![
            text(name).size(14).color(c.muted).width(120),
            text(value).font(theme::SEMI).size(14),
        ]
        .padding([12, 0])
        .into()
    };
    let summary = container(
        column![
            fact("Look", app.prefs.theme.name()),
            fact(
                "Reading",
                format!(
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
                ),
            ),
            fact("Library", count(folders, "folder", "folders")),
            fact("Sources", count(installed, "source", "sources")),
        ]
        .padding([4, 20]),
    )
    .style(theme::fill(c.surface, 12.0));
    let mut col = column![
        heading(
            "You're set",
            "Here's how hon starts. All of it is in Settings."
        ),
        summary
    ]
    .spacing(20);
    if folders == 0 && installed == 0 {
        col = col.push(
            text("With no folders or sources, the library starts empty. Add either from Settings or Sources.")
                .size(13)
                .color(c.faint),
        );
    }
    col.push(views::setting(
        "Covers from AniList",
        "hon looks titles up on AniList for their covers and artwork.",
        views::switch(app.prefs.covers, |on| Message::Pref(Pref::Covers(on))),
    ))
    .into()
}
