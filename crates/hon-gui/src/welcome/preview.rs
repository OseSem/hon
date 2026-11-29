//! A small hon, drawn with the real styles, so a look can be judged before it's kept. It
//! reads the palette in use, like the rest of the app, so it changes as soon as a look does.

use iced::widget::{Column, button, column, container, row, space, text, toggler};
use iced::{Alignment, Color, Element, Length};

use crate::Message;
use crate::theme::{self, colors, icon};

/// Made-up covers: each hue stands for a series' cover color.
const COVERS: [(Color, &str, u32); 4] = [
    (Color::from_rgb(0.85, 0.25, 0.3), "Ember", 7),
    (Color::from_rgb(0.2, 0.45, 0.85), "Tidewater", 3),
    (Color::from_rgb(0.3, 0.7, 0.4), "Greenhollow", 9),
    (Color::from_rgb(0.6, 0.35, 0.8), "Night Market", 5),
];

pub fn preview<'a>() -> Element<'a, Message> {
    let c = colors();
    let mut nav = Column::new().spacing(2);
    for (i, (glyph, name)) in [
        (icon::HOME, "Home"),
        (icon::LIBRARY, "Library"),
        (icon::COMPASS, "Discover"),
    ]
    .into_iter()
    .enumerate()
    {
        let on = i == 1;
        nav = nav.push(
            button(
                row![
                    icon(glyph, 13.0).color(if on { c.accent } else { c.muted }),
                    text(name).font(theme::SEMI).size(12),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .on_press(Message::Ignore)
            .padding([6, 9])
            .width(Length::Fill)
            .style(theme::nav(on)),
        );
    }
    let sidebar = container(column![text("hon").font(theme::BLACK).size(18), nav,].spacing(14))
        .padding([14, 10])
        .width(132)
        .height(Length::Fill)
        .style(|_: &iced::Theme| container::Style {
            background: Some(colors().deep.into()),
            border: iced::Border {
                radius: iced::border::Radius::new(0).top_left(13).bottom_left(13),
                ..iced::Border::default()
            },
            ..container::Style::default()
        });

    let search = container(
        row![
            icon(icon::SEARCH, 12.0).color(c.muted),
            text("Search your sources").size(12).color(c.faint),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([7, 14])
    .width(220)
    .style(|_: &iced::Theme| {
        let c = colors();
        container::Style {
            background: Some(theme::alpha(c.text, 0.08).into()),
            border: iced::Border {
                radius: 100.0.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        }
    });

    let mut shelf = iced::widget::Row::new().spacing(12);
    for (hue, title, read) in COVERS {
        let tone = theme::vivid(Some(hue));
        shelf = shelf.push(
            column![
                container(space())
                    .width(Length::Fill)
                    .height(84)
                    .style(theme::rounded_wash(Some(hue), 8.0)),
                text(title).font(theme::SEMI).size(12),
                meter(read, 12, tone),
            ]
            .spacing(7)
            .width(Length::Fill),
        );
    }

    let actions = row![
        button(
            row![
                icon(icon::PLAY, 12.0),
                text("Continue").font(theme::BOLD).size(12)
            ]
            .spacing(7)
            .align_y(Alignment::Center)
        )
        .on_press(Message::Ignore)
        .padding([8, 16])
        .style(theme::primary),
        button(text("Chapters").font(theme::BOLD).size(12))
            .on_press(Message::Ignore)
            .padding([8, 16])
            .style(theme::secondary),
        space().width(Length::Fill),
        text("Unread only").size(12).color(c.muted),
        toggler(true)
            .on_toggle(|_| Message::Ignore)
            .size(18)
            .style(theme::switch),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let main = container(
        column![
            search,
            text("Keep reading").font(theme::HEAVY).size(18),
            shelf,
            actions
        ]
        .spacing(14),
    )
    .padding([16, 20])
    .width(Length::Fill)
    .height(Length::Fill);

    container(row![sidebar, main])
        .padding(1)
        .height(300)
        .width(Length::Fill)
        .clip(true)
        .style(|_: &iced::Theme| {
            let c = colors();
            container::Style {
                background: Some(c.bg.into()),
                border: iced::Border {
                    color: c.line,
                    width: 1.0,
                    radius: 14.0.into(),
                },
                ..container::Style::default()
            }
        })
        .into()
}

fn meter<'a>(done: u32, total: u32, color: Color) -> Element<'a, Message> {
    let portion = |n: u32| Length::FillPortion(n as u16);
    row![
        container(space())
            .width(portion(done))
            .height(3)
            .style(theme::fill(color, 1.5)),
        container(space())
            .width(portion(total - done))
            .height(3)
            .style(theme::fill(theme::alpha(colors().text, 0.14), 1.5)),
    ]
    .into()
}
