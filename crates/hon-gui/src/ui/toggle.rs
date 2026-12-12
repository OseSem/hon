//! An on/off switch, `size` points tall and twice that wide:
//! `ui::toggle("tabs", app.prefs.tabs, 22., Some(send_with(|on| Message::Pref(Pref::Tabs(on)))))`.

use gpui::prelude::FluentBuilder;
use gpui::{
    Div, ElementId, InteractiveElement, ParentElement, Stateful, StatefulInteractiveElement,
    Styled, div, px,
};

use super::ValueHandler;
use crate::theme;

pub fn toggle(
    id: impl Into<ElementId>,
    on: bool,
    size: f32,
    on_toggle: Option<ValueHandler<bool>>,
) -> Stateful<Div> {
    let pad = (size * 0.14).round();
    let knob = size - pad * 2.0;
    let (track, ink) = theme::switch(on, false);
    let (lit, _) = theme::switch(on, true);
    let knob_el = div().size(px(knob)).rounded(px(knob / 2.0)).bg(ink);
    let base = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .w(px(size * 2.0))
        .h(px(size))
        .px(px(pad))
        .rounded(px(size / 2.0))
        .bg(track)
        .when(on, |d| d.justify_end())
        .child(knob_el);
    let Some(on_toggle) = on_toggle else {
        return base;
    };
    super::claim_press(base)
        .cursor_pointer()
        .hover(move |s| s.bg(lit))
        .on_click(move |_, window, cx| on_toggle(!on, window, cx))
}
