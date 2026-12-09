//! A small hon, drawn with the real styles, so a look can be judged before it's kept. It
//! reads the palette in use, like the rest of the app, so it changes as soon as a look does.

use gpui::{AnyElement, Div, IntoElement, ParentElement, Styled, div, px};

use crate::theme::{self, Color, alpha, colors, icon};
use crate::ui;
use crate::views::common::{column, row};
use crate::{Message, send, send_with};

/// Made-up covers: each hue stands for a series' cover color.
const COVERS: [(Color, &str, u32); 4] = [
    (Color::from_rgb(0.85, 0.25, 0.3), "Ember", 7),
    (Color::from_rgb(0.2, 0.45, 0.85), "Tidewater", 3),
    (Color::from_rgb(0.3, 0.7, 0.4), "Greenhollow", 9),
    (Color::from_rgb(0.6, 0.35, 0.8), "Night Market", 5),
];

#[allow(dead_code, reason = "phase B draws the screens that use these")]
pub fn preview() -> AnyElement {
    let c = colors();
    let mut nav = column(2.);
    for (i, (glyph, name)) in [
        (icon::HOME, "Home"),
        (icon::LIBRARY, "Library"),
        (icon::COMPASS, "Discover"),
    ]
    .into_iter()
    .enumerate()
    {
        let on = i == 1;
        nav = nav.child(
            ui::button(
                ("preview-nav", i),
                theme::nav(on),
                Some(send(Message::Ignore)),
            )
            .w_full()
            .px(px(9.))
            .py(px(6.))
            .gap(px(8.))
            .child(ui::icon(glyph, 13.).text_color(if on { c.accent } else { c.muted }))
            .child(ui::text(name, 12., theme::SEMI)),
        );
    }
    let sidebar = column(14.)
        .w(px(132.))
        .h_full()
        .flex_none()
        .px(px(10.))
        .py(px(14.))
        .rounded_l(px(13.))
        .bg(c.deep)
        .child(ui::text("hon", 18., theme::BLACK))
        .child(nav);

    let search = row(8.)
        .w(px(220.))
        .px(px(14.))
        .py(px(7.))
        .rounded(px(100.))
        .bg(alpha(c.text, 0.08))
        .child(ui::icon(icon::SEARCH, 12.).text_color(c.muted))
        .child(ui::text("Search your sources", 12., theme::BODY).text_color(c.faint));

    let mut shelf = div().flex().flex_row().w_full().gap(px(12.));
    for (hue, title, read) in COVERS {
        let tone = theme::vivid(Some(hue));
        shelf = shelf.child(
            column(7.)
                .flex_1()
                .min_w_0()
                .child(
                    theme::rounded_wash(Some(hue), 8.)
                        .on(div())
                        .w_full()
                        .h(px(84.)),
                )
                .child(ui::text(title, 12., theme::SEMI).whitespace_nowrap())
                .child(meter(read, 12, tone)),
        );
    }

    let actions = row(10.)
        .w_full()
        .child(
            ui::button(
                "preview-continue",
                theme::primary,
                Some(send(Message::Ignore)),
            )
            .px(px(16.))
            .py(px(8.))
            .gap(px(7.))
            .child(ui::icon(icon::PLAY, 12.))
            .child(ui::text("Continue", 12., theme::BOLD)),
        )
        .child(
            ui::button(
                "preview-chapters",
                theme::secondary,
                Some(send(Message::Ignore)),
            )
            .px(px(16.))
            .py(px(8.))
            .child(ui::text("Chapters", 12., theme::BOLD)),
        )
        .child(div().flex_1())
        .child(ui::text("Unread only", 12., theme::BODY).text_color(c.muted))
        .child(ui::toggle(
            "preview-unread",
            true,
            18.,
            Some(send_with(|_| Message::Ignore)),
        ));

    let main = column(14.)
        .flex_1()
        .min_w_0()
        .h_full()
        .px(px(20.))
        .py(px(16.))
        .child(search)
        .child(ui::text("Keep reading", 18., theme::HEAVY))
        .child(shelf)
        .child(actions);

    // iced drew the outline over a 1-point padding; gpui's border takes that room itself.
    div()
        .flex()
        .flex_row()
        .w_full()
        .h(px(300.))
        .flex_none()
        .overflow_hidden()
        .rounded(px(14.))
        .border_1()
        .border_color(c.line)
        .bg(c.bg)
        .child(sidebar)
        .child(main)
        .into_any_element()
}

/// How far a made-up series is read: the read part in its color, the rest faint.
fn meter(done: u32, total: u32, color: Color) -> Div {
    let bar = |share: u32, c: Color| {
        div()
            .h(px(3.))
            .rounded(px(1.5))
            .bg(c)
            .flex_grow(share as f32)
            .flex_shrink(1.)
            .flex_basis(px(0.))
    };
    div()
        .flex()
        .flex_row()
        .w_full()
        .child(bar(done, color))
        .child(bar(total - done, alpha(colors().text, 0.14)))
}
