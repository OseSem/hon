//! A pick list: a pill showing the chosen option (or a placeholder) that opens a menu of the
//! rest below it.
//!
//! ```ignore
//! ui::dropdown("batch", Batch::MENU.iter().map(|b| b.to_string().into()).collect(), None,
//!     "Download", Rc::new(|i, w, cx| send(Message::DownloadMany(Batch::MENU[i]))(w, cx)))
//!     .action(true)
//! ```
//!
//! `.action(true)` styles it as a button among buttons (the series page's Download menu);
//! otherwise it's a quiet field, as in settings.

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement, Styled, Window, anchored, deferred, div, px,
};

use super::ValueHandler;
use crate::theme::{self, alpha};

#[derive(IntoElement)]
pub struct Dropdown {
    id: ElementId,
    options: Vec<SharedString>,
    selected: Option<usize>,
    placeholder: SharedString,
    on_select: ValueHandler<usize>,
    action: bool,
    width: Option<f32>,
    size: f32,
}

pub fn dropdown(
    id: impl Into<ElementId>,
    options: Vec<SharedString>,
    selected: Option<usize>,
    placeholder: impl Into<SharedString>,
    on_select: ValueHandler<usize>,
) -> Dropdown {
    Dropdown {
        id: id.into(),
        options,
        selected,
        placeholder: placeholder.into(),
        on_select,
        action: false,
        width: None,
        size: 14.0,
    }
}

impl Dropdown {
    pub fn action(mut self, action: bool) -> Self {
        self.action = action;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn text_size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }
}

impl RenderOnce for Dropdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let open = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let is_open = *open.read(cx);
        let c = theme::colors();
        let look = |hovered: bool| theme::picker(hovered || is_open, self.action);
        let (rest, lit) = (look(false), look(true));
        let label = match self.selected.and_then(|i| self.options.get(i)) {
            Some(s) => s.clone(),
            None => self.placeholder.clone(),
        };
        let ink = if self.selected.is_some() || self.action {
            c.text
        } else {
            c.faint
        };
        let toggle = {
            let open = open.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                open.update(cx, |o, cx| {
                    *o = !*o;
                    cx.notify();
                });
            }
        };
        let field = rest
            .on(super::claim_press(div().id(self.id.clone())))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .px(px(if self.action { 22. } else { 12. }))
            .py(px(if self.action { 12. } else { 7. }))
            .cursor_pointer()
            .when_some(self.width, |d, w| d.w(px(w)))
            .hover(move |s| lit.on(s))
            .on_click(toggle)
            .child(
                super::text(
                    label,
                    self.size,
                    if self.action {
                        theme::BOLD
                    } else {
                        theme::BODY
                    },
                )
                .text_color(ink)
                .min_w_0()
                .truncate(),
            )
            .child(super::icon('\u{e071}', 14.).text_color(if self.action {
                c.text
            } else {
                c.muted
            }));

        let menu: Option<AnyElement> = is_open.then(|| {
            let items = self.options.iter().enumerate().map(|(i, option)| {
                let on_select = self.on_select.clone();
                let open = open.clone();
                let chosen = self.selected == Some(i);
                div()
                    .id(("option", i))
                    .px(px(12.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(chosen, |d| d.bg(c.accent).text_color(c.on_accent))
                    .when(!chosen, |d| d.hover(move |s| s.bg(alpha(c.text, 0.08))))
                    .child(super::text(option.clone(), self.size, theme::BODY).truncate())
                    .on_click(move |_, window, cx| {
                        open.update(cx, |o, cx| {
                            *o = false;
                            cx.notify();
                        });
                        on_select(i, window, cx);
                    })
            });
            let close = open.clone();
            deferred(
                anchored().anchor(Anchor::TopLeft).snap_to_window().child(
                    theme::menu()
                        .on(div().id("menu"))
                        .mt(px(4.))
                        .p(px(4.))
                        .min_w(px(160.))
                        .max_w(px(380.))
                        .max_h(px(420.))
                        .overflow_y_scroll()
                        .text_color(c.text)
                        .occlude()
                        .on_mouse_down_out(move |_, _, cx| {
                            close.update(cx, |o, cx| {
                                *o = false;
                                cx.notify();
                            });
                        })
                        .children(items),
                ),
            )
            .with_priority(1)
            .into_any_element()
        });

        div().flex_none().child(field).children(menu)
    }
}
