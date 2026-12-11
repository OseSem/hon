//! A label that shows when the pointer rests on an element a moment:
//! `ui::tip(button, "Keyboard shortcuts")`. The element needs an id (buttons have one).

use std::time::Duration;

use gpui::{
    Context, Div, IntoElement, ParentElement, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::theme;

pub fn tip(e: Stateful<Div>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();
    e.tooltip(move |_, cx| gpui::AppContext::new(cx, |_| Tip(label.clone())).into())
        .tooltip_show_delay(Duration::from_millis(350))
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let look = theme::tooltip();
        // gpui puts a tooltip at the pointer; the gap keeps it clear of the cursor.
        div().pl(px(6.)).pt(px(18.)).child(
            look.on(super::text::font_of(div(), theme::BODY))
                .px(px(9.))
                .py(px(5.))
                .text_size(px(12.))
                .line_height(super::text::line_height())
                .whitespace_nowrap()
                .child(self.0.clone()),
        )
    }
}
