//! The popup over the screen that asks which categories a series goes in, or makes, renames,
//! moves and deletes them. Its state and what its controls do are `crate::categories`.

use std::collections::HashSet;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Div, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use hon_core::db::{Category, NewSeries};

use super::common::{column, fill, row};
use crate::categories::{Change, Kind, LIST, Msg, NEW_INPUT, Popup, RENAME_INPUT};
use crate::theme::{self, Color, alpha, colors, icon};
use crate::ui::{self, Handler};
use crate::{App, Message, send, send_with};

/// A category's line in either list.
const ROW_H: f32 = 48.0;
/// The popup without its list: what's left of the window is the list's to scroll in.
const AROUND: f32 = 340.0;

fn on(msg: Msg) -> Handler {
    send(Message::Categories(msg))
}

pub fn category_popup(app: &App, screen: AnyElement, popup: &Popup) -> AnyElement {
    let all = &app.categories.all;
    let (title, about, rows, foot): (_, SharedString, Vec<AnyElement>, _) = match &popup.kind {
        Kind::File {
            series,
            adding,
            ticked,
        } => (
            if *adding {
                "Add to library"
            } else {
                "Categories"
            },
            series.title.clone().into(),
            all.iter().map(|c| tick_row(c, ticked)).collect(),
            row(10.)
                .child(fill())
                .child(pill_button("category-cancel", "Cancel", false, Msg::Close))
                .child(pill_button(
                    "category-save",
                    if *adding { "Add to library" } else { "Save" },
                    true,
                    Msg::Save,
                )),
        ),
        Kind::Edit(change) => (
            "Categories",
            match all.len() {
                0 => "Sort your library your own way. A series can be in several.",
                1 => "A series can be in several categories.",
                _ => "Drag them into the order you want.",
            }
            .into(),
            (all.iter().enumerate())
                .map(|(i, c)| edit_row(app, i, c, change.as_ref()))
                .collect(),
            row(10.)
                .when(!all.is_empty(), |foot| {
                    foot.child(
                        ui::text("New series go to", 13., theme::BODY)
                            .text_color(colors().muted)
                            .flex_none(),
                    )
                    .child(new_series(app))
                })
                .child(fill())
                .child(pill_button("category-done", "Done", true, Msg::Save)),
        ),
    };
    let close = ui::button(
        "category-close",
        theme::round_icon(false),
        Some(on(Msg::Close)),
    )
    .p(px(8.))
    .child(ui::icon(icon::CLOSE, 16.));
    let head = div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(12.))
        .child(
            column(4.)
                .flex_1()
                .min_w_0()
                .child(ui::text(title, 22., theme::HEAVY))
                .child(
                    ui::text(about, 13., theme::BODY)
                        .text_color(colors().muted)
                        .truncate(),
                ),
        )
        .child(close);
    let full = rows.len() as f32 * ROW_H;
    let height = full.min((app.window_size().1 - AROUND).max(ROW_H * 2.));
    let list = (!rows.is_empty()).then(|| {
        let rows = column(0.).w_full().children(rows);
        // Room for the scrollbar beside the rows.
        ui::scrollable(LIST, rows.when(full > height, |r| r.pr(px(14.))))
            .w_full()
            .h(px(height))
    });
    let card = theme::floating()
        .on(div())
        .flex()
        .flex_col()
        .gap(px(18.))
        .w_full()
        .max_w(px(520.))
        .p(px(26.))
        .child(head)
        .children(list)
        .child(new_field(popup))
        .child(foot);
    let scrim = div()
        .id("category-scrim")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(32.))
        .bg(alpha(colors().deep, 0.78))
        .occlude()
        .child(card);
    div()
        .relative()
        .size_full()
        .child(screen)
        .child(scrim)
        .into_any_element()
}

fn pill_button(id: &'static str, label: &'static str, main: bool, msg: Msg) -> impl IntoElement {
    let look = move |status| {
        if main {
            theme::primary(status)
        } else {
            theme::secondary(status)
        }
    };
    ui::button(id, look, Some(on(msg)))
        .px(px(18.))
        .py(px(9.))
        .child(ui::text(label, 13., theme::BOLD).whitespace_nowrap())
}

/// Names a new category, and says why when a name is refused.
fn new_field(popup: &Popup) -> Div {
    let input = ui::text_input(NEW_INPUT, &popup.draft, "New category")
        .on_input(send_with(|name| Message::Categories(Msg::Draft(name))))
        .on_submit(on(Msg::Create))
        .flex_1()
        .min_w_0()
        .h(px(38.))
        .px(px(12.));
    let typed = !popup.draft.trim().is_empty();
    let add = ui::button(
        "category-add",
        theme::secondary,
        typed.then(|| on(Msg::Create)),
    )
    .h(px(38.))
    .px(px(16.))
    .gap(px(7.))
    .child(ui::icon(icon::PLUS, 14.))
    .child(ui::text("Add", 13., theme::BOLD));
    column(8.)
        .child(row(8.).w_full().child(input).child(add))
        .children(
            popup
                .error
                .clone()
                .map(|e| ui::text(e, 13., theme::BODY).text_color(colors().danger)),
        )
}

fn name(category: &Category) -> Div {
    ui::text(category.name.clone(), 14., theme::SEMI)
        .min_w_0()
        .truncate()
}

fn tick_row(category: &Category, ticked: &HashSet<i64>) -> AnyElement {
    let c = colors();
    let on_now = ticked.contains(&category.id);
    let (glyph, ink) = if on_now {
        (icon::SQUARE_CHECK, c.accent)
    } else {
        (icon::SQUARE, c.faint)
    };
    ui::button(
        ("category-tick", category.id as u64),
        theme::row,
        Some(on(Msg::Tick(category.id))),
    )
    .w_full()
    .h(px(ROW_H))
    .px(px(10.))
    .gap(px(12.))
    .child(ui::icon(glyph, 18.).text_color(ink))
    .child(name(category).flex_1())
    .into_any_element()
}

/// A category picked up to move, and what follows the pointer.
struct Dragged {
    id: i64,
    from: usize,
    name: String,
}

struct Lifted(String);

impl Render for Lifted {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        theme::floating()
            .on(div())
            .max_w(px(300.))
            .px(px(14.))
            .py(px(9.))
            .child(ui::text(self.0.clone(), 14., theme::SEMI).truncate())
    }
}

fn edit_row(app: &App, i: usize, category: &Category, change: Option<&Change>) -> AnyElement {
    let c = colors();
    let id = category.id;
    let line = row(6.).w_full().h(px(ROW_H)).px(px(6.));
    let small = |what: &'static str, glyph: char, ink: Color, hint: &'static str, msg: Msg| {
        ui::tip(
            ui::button((what, id as u64), theme::round_icon(false), Some(on(msg)))
                .p(px(8.))
                .child(ui::icon(glyph, 15.).text_color(ink)),
            hint,
        )
    };
    match change {
        Some(Change::Rename(which, to)) if *which == id => {
            let input = ui::text_input(RENAME_INPUT, to, "Name")
                .on_input(send_with(|name| Message::Categories(Msg::NewName(name))))
                .on_submit(on(Msg::Confirm))
                .flex_1()
                .min_w_0()
                .h(px(36.))
                .px(px(12.));
            return line
                .child(input)
                .child(small("save", icon::CHECK, c.accent, "Rename", Msg::Confirm))
                .child(small("keep", icon::CLOSE, c.muted, "Cancel", Msg::Keep))
                .into_any_element();
        }
        Some(Change::Delete(which)) if *which == id => {
            let stay = match app.categories.count(id) {
                0 => "No series are in it.".to_string(),
                1 => "Its series stays in your library.".into(),
                n => format!("Its {n} series stay in your library."),
            };
            let words = column(1.)
                .flex_1()
                .min_w_0()
                .child(ui::text(format!("Delete {}?", category.name), 14., theme::SEMI).truncate())
                .child(
                    ui::text(stay, 12., theme::BODY)
                        .text_color(c.muted)
                        .truncate(),
                );
            let button = |id: &'static str, label: &'static str, ink: Color, msg: Msg| {
                ui::button(id, theme::ghost, Some(on(msg)))
                    .px(px(12.))
                    .py(px(7.))
                    .child(ui::text(label, 13., theme::BOLD).text_color(ink))
            };
            return line
                .pl(px(10.))
                .child(words)
                .child(button("category-keep", "Keep", c.muted, Msg::Keep))
                .child(button("category-delete", "Delete", c.danger, Msg::Confirm))
                .into_any_element();
        }
        _ => {}
    }
    let dragged = Dragged {
        id,
        from: i,
        name: category.name.clone(),
    };
    line.id(("category-row", id as u64))
        .rounded(px(8.))
        .cursor_grab()
        .hover(move |s| s.bg(alpha(c.text, 0.05)))
        .child(
            div()
                .p(px(4.))
                .flex_none()
                .child(ui::icon(icon::GRIP, 15.).text_color(c.faint)),
        )
        .child(name(category).flex_1())
        .child(
            ui::text(app.categories.count(id).to_string(), 13., theme::BODY)
                .text_color(c.faint)
                .flex_none()
                .pr(px(6.)),
        )
        .child(small(
            "rename",
            icon::PENCIL,
            c.muted,
            "Rename",
            Msg::Rename(id),
        ))
        .child(small(
            "delete",
            icon::TRASH,
            c.muted,
            "Delete",
            Msg::Delete(id),
        ))
        .on_drag(dragged, |d, _, _, cx| cx.new(|_| Lifted(d.name.clone())))
        // A line where it would land: after this one when it comes from above.
        .drag_over::<Dragged>(move |s, d, _, _| {
            let s = s.border_color(colors().accent);
            match d.from.cmp(&i) {
                std::cmp::Ordering::Less => s.border_b_2(),
                std::cmp::Ordering::Equal => s,
                std::cmp::Ordering::Greater => s.border_t_2(),
            }
        })
        .on_drop(move |d: &Dragged, window, cx| on(Msg::Move(d.id, i))(window, cx))
        .into_any_element()
}

/// Where series added to the library go.
fn new_series(app: &App) -> impl IntoElement {
    let to: Vec<NewSeries> = [NewSeries::Ask, NewSeries::Uncategorized]
        .into_iter()
        .chain(app.categories.all.iter().map(|c| NewSeries::Category(c.id)))
        .collect();
    let names = ["Ask me", "No category"]
        .into_iter()
        .map(SharedString::from)
        .chain(app.categories.all.iter().map(|c| c.name.clone().into()))
        .collect();
    let selected = to.iter().position(|t| *t == app.categories.new_series);
    ui::dropdown(
        "category-new-series",
        names,
        selected,
        "Ask me",
        send_with(move |i: usize| Message::Categories(Msg::NewSeries(to[i]))),
    )
    .text_size(13.)
    .width(180.)
}
